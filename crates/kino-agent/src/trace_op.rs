//! `trace_image`: converts a picture region into a group of
//! flat-color vector paths, one per color region, largest first, at the region's place and size in
//! the scene. `kino_blocks::trace` traces; `kino_ops::import_svg_to_layers` makes the layers.

use std::path::Path;
use std::process::Command;

use kino_blocks::trace::{TraceBackground, TraceOptions, TraceSuggest, trace_regions, traced_svg};
use kino_schema::{Document, LayerType};
use serde_json::{Map, Value, json};

use crate::reach_ops::Reached;
use crate::refs::RefResolver;

/// The traced grid: twice the file's pixels, at most a 1080p frame's pixel count (anti-aliased
/// edges become smooth half-pixel steps; small caps keep their counters).
const WORK_PIXELS: f64 = 1920.0 * 1080.0;
/// Stroke width of as:"outline" paths, scene px.
const OUTLINE_WIDTH: f64 = 2.0;

/// Names the group and chooses its id before the edit runs, so later ops of the same edit can
/// name it: "trace", then "trace-2" when the scene has one.
pub fn prepare(obj: &mut Map<String, Value>, resolver: &mut RefResolver) {
    // lines:true makes one path layer, "lines", so no "<name> 1" to avoid.
    let lines = obj.get("lines").and_then(Value::as_bool) == Some(true);
    let base = obj
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or(if lines { "lines" } else { "trace" })
        .to_string();
    let mut name = base.clone();
    let mut n = 2;
    while resolver.layer_name_taken(&name)
        || (!lines && resolver.layer_name_taken(&format!("{name} 1")))
    {
        name = format!("{base}-{n}");
        n += 1;
    }
    let id = obj
        .get("groupId")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    if let Some(scene) = obj.get("sceneId").and_then(Value::as_str) {
        resolver.declare_layer(id.clone(), scene.to_string(), name.clone());
    }
    obj.insert("name".into(), json!(name));
    obj.insert("groupId".into(), json!(id));
}

fn media_id(src: &str) -> Option<&str> {
    let id = src.strip_prefix("/api/media/")?;
    let fine = !id.is_empty()
        && !id.contains("..")
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'));
    fine.then_some(id)
}

fn region(op: &Value, label: &str) -> Result<Option<[f64; 4]>, String> {
    let Some(raw) = op.get("region") else {
        return Ok(None);
    };
    let values: Vec<f64> = raw
        .as_array()
        .map(|items| items.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    match values.as_slice() {
        [x, y, w, h] if *w > 0.0 && *h > 0.0 => Ok(Some([*x, *y, *w, *h])),
        _ => Err(format!(
            "region is [x, y, width, height] in {label} pixels, width and height above 0."
        )),
    }
}

/// One frame of the file as a picture: an image file read as is, a video frame through FFmpeg.
fn read_picture(
    ffmpeg: &Path,
    file: &Path,
    video: bool,
    seconds: f64,
) -> Result<image::RgbaImage, String> {
    let bytes = if video {
        let done = Command::new(ffmpeg)
            .args(["-hide_banner", "-nostdin", "-v", "error", "-ss"])
            .arg(format!("{:.3}", seconds.max(0.0)))
            .arg("-i")
            .arg(file)
            .args([
                "-frames:v",
                "1",
                "-f",
                "image2pipe",
                "-vcodec",
                "png",
                "pipe:1",
            ])
            .output()
            .map_err(|e| format!("FFmpeg did not start: {e}"))?;
        if !done.status.success() || done.stdout.is_empty() {
            return Err(format!(
                "FFmpeg could not read a frame at {seconds:.2} s: {}",
                String::from_utf8_lossy(&done.stderr)
                    .lines()
                    .next()
                    .unwrap_or("no frame")
            ));
        }
        done.stdout
    } else {
        std::fs::read(file).map_err(|e| format!("could not read the picture: {e}"))?
    };
    image::load_from_memory(&bytes)
        .map(|picture| picture.to_rgba8())
        .map_err(|e| format!("could not decode the picture: {e}"))
}

struct Pixels {
    rgba: Vec<u8>,
    width: usize,
    height: usize,
    scale: f64,
    place: [f64; 4],
}

fn region_pixels(
    svc_media: &Path,
    ffmpeg: &Path,
    doc: &Document,
    op: &Value,
) -> Result<Pixels, String> {
    let scene_id = op.get("sceneId").and_then(Value::as_str).unwrap_or("");
    let scene = doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or("trace_image needs a scene.")?;
    let (src, video, seconds, mut layer_box) = match op.get("layerId").and_then(Value::as_str) {
        Some(id) => {
            let layer = scene
                .layers
                .iter()
                .find(|l| l.id == id)
                .ok_or_else(|| format!("No layer \"{id}\" in this scene."))?;
            if !matches!(layer.layer_type, LayerType::Video | LayerType::Image) {
                return Err(format!(
                    "trace_image reads a video or image layer, and \"{}\" is a {} layer.",
                    layer.name,
                    serde_json::to_value(layer.layer_type)
                        .ok()
                        .and_then(|v| v.as_str().map(str::to_string))
                        .unwrap_or_default()
                ));
            }
            let video = layer.layer_type == LayerType::Video;
            let time = op.get("time").and_then(Value::as_f64).unwrap_or(0.0);
            let seconds = if video {
                kino_anim::playback::media_frame_state(layer, time).source_time
            } else {
                0.0
            };
            let frame = [layer.x, layer.y, layer.width, layer.height];
            let want = region(op, "scene")?.unwrap_or(frame);
            let (x0, y0) = (want[0].max(frame[0]), want[1].max(frame[1]));
            let x1 = (want[0] + want[2]).min(frame[0] + frame[2]);
            let y1 = (want[1] + want[3]).min(frame[1] + frame[3]);
            if x1 - x0 < 2.0 || y1 - y0 < 2.0 {
                return Err(format!(
                    "region {want:?} is outside \"{}\" ({}, {}, {}, {}).",
                    layer.name,
                    frame[0].round(),
                    frame[1].round(),
                    frame[2].round(),
                    frame[3].round()
                ));
            }
            let place = [x0, y0, x1 - x0, y1 - y0];
            let share = [
                (x0 - frame[0]) / frame[2],
                (y0 - frame[1]) / frame[3],
                (x1 - x0) / frame[2],
                (y1 - y0) / frame[3],
            ];
            (layer.src.clone(), video, seconds, Some((share, place)))
        }
        None => {
            let src = op
                .get("media")
                .or_else(|| op.get("src"))
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let lower = src.to_ascii_lowercase();
            let video = [".mp4", ".mov", ".webm", ".m4v", ".mkv"]
                .iter()
                .any(|ext| lower.ends_with(ext));
            let seconds = op.get("time").and_then(Value::as_f64).unwrap_or(0.0);
            (src, video, seconds, None)
        }
    };
    let file = media_id(&src).map(|id| svc_media.join(id));
    let Some(file) = file.filter(|f| f.is_file()) else {
        return Err(format!(
            "the picture {src:?} is not in kino's media library; import it with project {{action:\"import\", file}} and use its src."
        ));
    };
    let picture = read_picture(ffmpeg, &file, video, seconds)?;
    let (iw, ih) = (picture.width() as f64, picture.height() as f64);
    let (share, place) = match layer_box.take() {
        Some(found) => found,
        None => {
            let want = region(op, "file")?.unwrap_or([0.0, 0.0, iw, ih]);
            let (x0, y0) = (want[0].max(0.0), want[1].max(0.0));
            let (x1, y1) = ((want[0] + want[2]).min(iw), (want[1] + want[3]).min(ih));
            if x1 - x0 < 2.0 || y1 - y0 < 2.0 {
                return Err(format!(
                    "region {want:?} is outside the picture ({iw}x{ih})."
                ));
            }
            (
                [x0 / iw, y0 / ih, (x1 - x0) / iw, (y1 - y0) / ih],
                [x0, y0, x1 - x0, y1 - y0],
            )
        }
    };
    let (sx, sy) = ((share[0] * iw).floor(), (share[1] * ih).floor());
    let sw = (share[2] * iw).round().clamp(1.0, iw - sx);
    let sh = (share[3] * ih).round().clamp(1.0, ih - sy);
    let factor = (WORK_PIXELS / (sw * sh)).sqrt().min(2.0);
    let width = ((sw * factor).round() as u32).max(2);
    let height = ((sh * factor).round() as u32).max(2);
    let cut =
        image::imageops::crop_imm(&picture, sx as u32, sy as u32, sw as u32, sh as u32).to_image();
    let sized =
        image::imageops::resize(&cut, width, height, image::imageops::FilterType::CatmullRom);
    Ok(Pixels {
        rgba: sized.into_raw(),
        width: width as usize,
        height: height as usize,
        scale: place[2] / width as f64,
        place,
    })
}

fn options(op: &Value, scale: f64) -> Result<TraceOptions, String> {
    let mut options = TraceOptions {
        scale,
        ..TraceOptions::default()
    };
    if let Some(colors) = op.get("colors") {
        match colors.as_u64() {
            Some(n @ 2..=12) => options.colors = n as usize,
            _ => return Err("colors is a whole number from 2 to 12.".into()),
        }
    }
    if let Some(smooth) = op.get("smooth") {
        match smooth.as_f64() {
            Some(s) if (0.0..=2.0).contains(&s) => options.smooth = s,
            _ => return Err("smooth is from 0 (straight lines) to 2.".into()),
        }
    }
    if let Some(area) = op.get("minArea") {
        match area.as_f64() {
            Some(a) if a >= 0.0 => options.min_area = a,
            _ => return Err("minArea is a number of square pixels, 0 or more.".into()),
        }
    }
    match op.get("as").map(|v| v.as_str()) {
        None | Some(Some("fill")) => {}
        Some(Some("outline")) => options.outline = true,
        _ => return Err("as is \"fill\" or \"outline\".".into()),
    }
    options.background = match op.get("background").map(|v| v.as_str()) {
        None | Some(Some("auto")) => TraceBackground::Auto,
        Some(Some("none")) => TraceBackground::None,
        Some(Some(color)) if crate::cutout_op::is_hex(color) => {
            TraceBackground::Color(crate::cutout_op::hex_color(color))
        }
        _ => {
            return Err("background is \"auto\" (the color on most of the region's border), \"none\" (keep every color) or \"#rrggbb\".".into());
        }
    };
    Ok(options)
}

/// Runs one prepared trace_image op on `doc`.
pub async fn apply(media_root: &Path, doc: &Document, op: &Value) -> Result<Reached, String> {
    // lines:true draws the clip's subject as line art over time (`line_art.rs`).
    if op.get("lines").and_then(Value::as_bool) == Some(true) {
        return Box::pin(crate::line_art::apply(media_root, doc, op)).await;
    }
    if op.get("layerId").is_none() && op.get("media").is_none() && op.get("src").is_none() {
        return Err(
            "trace_image needs layer (a video or image layer) or media (an imported src).".into(),
        );
    }
    // Checked before any decoding, so a bad field costs nothing.
    options(op, 1.0)?;
    let (media_root, doc_for_read, op_for_read) =
        (media_root.to_path_buf(), doc.clone(), op.clone());
    let ffmpeg = kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path;
    let (pixels, result, opts) = tokio::task::spawn_blocking(move || -> Result<_, String> {
        let pixels = region_pixels(&media_root, &ffmpeg, &doc_for_read, &op_for_read)?;
        let opts = options(&op_for_read, pixels.scale)?;
        let result = trace_regions(&pixels.rgba, pixels.width, pixels.height, &opts);
        Ok((pixels, result, opts))
    })
    .await
    .map_err(|e| format!("trace_image stopped: {e}"))??;
    if result.paths.is_empty() {
        return Err(format!(
            "nothing was left to trace in the region: every color region was the background ({}) or smaller than minArea. Send background:\"none\" or a smaller minArea.",
            result.background.clone().unwrap_or_else(|| "none".into())
        ));
    }
    let name = op
        .get("name")
        .and_then(Value::as_str)
        .unwrap_or("trace")
        .to_string();
    let [x, y, w, h] = pixels.place;
    let svg = traced_svg(&result, w, h, &name, opts.outline, OUTLINE_WIDTH);
    let imported = kino_ops::import_svg_to_layers(
        &svg,
        &kino_geom::svg_import::SvgImportOptions {
            explicit_name: true,
            name: Some(name.clone()),
        },
    )
    .map_err(|e| e.to_string())?;
    let mut layers = imported.layers;
    let group_index = layers
        .iter()
        .position(|l| l.parent_id.is_none())
        .ok_or("the traced picture made no layers.")?;
    let old_id = layers[group_index].id.clone();
    let group_id = op
        .get("groupId")
        .and_then(Value::as_str)
        .map(str::to_string)
        .unwrap_or_else(|| old_id.clone());
    let mut index = 0;
    for (i, layer) in layers.iter_mut().enumerate() {
        if i == group_index {
            layer.id = group_id.clone();
            layer.name = name.clone();
            layer.x += x;
            layer.y += y;
            continue;
        }
        index += 1;
        layer.name = format!("{name} {index}");
        if layer.parent_id.as_deref() == Some(old_id.as_str()) {
            layer.parent_id = Some(group_id.clone());
        } else if layer.parent_id.is_none() {
            layer.x += x;
            layer.y += y;
        }
    }
    let scene_id = op.get("sceneId").and_then(Value::as_str).unwrap_or("");
    let mut next = doc.clone();
    next.scenes
        .iter_mut()
        .find(|s| s.id == scene_id)
        .ok_or("trace_image needs a scene.")?
        .layers
        .extend(layers);
    let colors = opts.colors;
    let mut notes = Vec::new();
    match result.suggest {
        Some(TraceSuggest::Photo) => notes.push(format!(
            "trace_image: the region looks photographic (mean color error {} at colors:{colors}; flat art is under 16 at 12 colors or fewer): the shapes are posterized. Trace a flat graphic instead.",
            result.error
        )),
        Some(TraceSuggest::Colors(better)) => notes.push(format!(
            "trace_image: colors:{colors} leaves a mean color error of {}; colors:{better} traces this region as flat art.",
            result.error
        )),
        None => {}
    }
    if result.dropped > 0 {
        notes.push(format!(
            "trace_image: {} small shapes past the first 60 were left out; raise minArea or lower colors.",
            result.dropped
        ));
    }
    let points: usize = result.paths.iter().map(|p| p.points).sum();
    notes.push(format!(
        "trace_image: group {name}, {} paths, {points} points at [{}, {}, {}, {}].",
        result.paths.len(),
        x.round(),
        y.round(),
        w.round(),
        h.round()
    ));
    Ok(Reached {
        document: next,
        notes,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_background_may_be_a_three_digit_color() {
        let background = |color: &str| {
            let op = serde_json::json!({ "op": "trace_image", "background": color });
            options(&op, 1.0).map(|options| match options.background {
                TraceBackground::Color(rgb) => Some(rgb),
                _ => None,
            })
        };
        assert_eq!(background("#f80"), Ok(Some([255, 136, 0])));
        assert_eq!(background("#ff8800"), Ok(Some([255, 136, 0])));
        assert!(background("#ff880").is_err());
    }
}
