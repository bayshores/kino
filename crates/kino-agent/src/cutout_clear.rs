//! `cut_out {layer, engine:"color", color?, keepInside?}` (`backend/cutout/clear-background.mjs`,
//! `backend/agent/clear-background-operation.mjs`): clears the flat background of a picture cut
//! from an app's screenshot (a tile, a logo, a settings row), so it no longer shows as a rectangle
//! on another backdrop. The background color (the most common color of the picture's 2 px border,
//! or one the agent gives) becomes transparency by color-to-alpha: each pixel gets the least
//! opacity that explains it as some color over the background, and that color. keepInside clears
//! only the background joined to the border (within NEAR of its color, plus a RIM for the
//! anti-aliased edge), so an enclosed detail inside a card stays opaque. The cleared picture joins
//! the library as "<name> (clear).png" and the layer itself plays it (replace_media), so its
//! place, size, timing and animations stay.

use std::collections::HashMap;
use std::path::Path;

use kino_ops::{OperationContext, apply_operations};
use kino_schema::Document;
use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::cutout_op::{base_name, hex_color, is_hex, label, round, uploaded};
use crate::reach_ops::Reached;
use crate::track_op::{cache_key, file_stamp, library_file, prune};

/// Bumped when the same file and settings would give another picture.
const CLEAR_FORMAT: u32 = 1;
/// The border read for the background color, in pixels.
const BORDER: usize = 2;
/// keepInside: a pixel joins the outside when no channel is further than this from the
/// background, and the outside then grows by RIM pixels so the anti-aliased edge is cleared too.
const NEAR: i32 = 40;
const RIM: usize = 2;
/// The largest picture read (a 5K screenshot is 14.7 million pixels).
const MAX_PIXELS: u64 = 40_000_000;
/// The border's most common color must cover this share of its opaque pixels to count as flat.
const FLAT_SHARE: f64 = 0.5;
/// A note suggests keepInside when more than this share is left partly see-through.
const PARTIAL_NOTE: f64 = 0.25;
/// The most kept cleared pictures (shared with cut_out's own records; the oldest go first).
const MAX_CACHED: usize = 200;
/// The fields engine "color" takes.
const CLEAR_FIELDS: &[&str] = &[
    "type",
    "op",
    "layer",
    "layerId",
    "scene",
    "sceneId",
    "engine",
    "color",
    "keepInside",
];

fn hex(rgb: [u8; 3]) -> String {
    format!("#{:02x}{:02x}{:02x}", rgb[0], rgb[1], rgb[2])
}

/// The checks for engine "color" (`checkClearBackground`).
pub fn check(obj: &Map<String, Value>) -> Result<(), String> {
    let mut extra: Vec<&str> = Vec::new();
    for key in obj.keys().filter(|k| !CLEAR_FIELDS.contains(&k.as_str())) {
        let named = match key.as_str() {
            "referenceId" => "above or behind",
            "behindText" => "behind",
            other => other,
        };
        if !extra.contains(&named) {
            extra.push(named);
        }
    }
    if !extra.is_empty() {
        return Err(format!(
            "engine \"color\" clears the flat background of an image layer in place and takes layer, color and keepInside; {} {} for the subject engines.",
            extra.join(", "),
            if extra.len() > 1 { "are" } else { "is" }
        ));
    }
    if !obj.get("layerId").is_some_and(Value::is_string) {
        return Err(
            "cut_out engine \"color\" needs layer: the image layer whose flat background to clear."
                .into(),
        );
    }
    if let Some(color) = obj.get("color")
        && !color.as_str().is_some_and(|c| c == "auto" || is_hex(c))
    {
        return Err(format!(
            "color is the background color to clear: \"auto\" (default: the most common color of the picture's border) or \"#rrggbb\", not {color}."
        ));
    }
    if let Some(keep) = obj.get("keepInside")
        && !keep.is_boolean()
    {
        return Err(format!(
            "keepInside must be true (clear only the background joined to the picture's edge, so a card's fill and details stay opaque) or false (default), not {keep}."
        ));
    }
    Ok(())
}

/// The border's background (`borderColor`): the most common color of its opaque pixels (grouped
/// by 8 levels a channel, then the most common exact color in that group, so a JPEG's noise still
/// gives one color), the share of those pixels in its group, and the share of the border already
/// under half opacity.
fn border_color(data: &[u8], width: usize, height: usize) -> (Option<[u8; 3]>, f64, f64) {
    let mut groups: HashMap<u32, (usize, HashMap<u32, usize>)> = HashMap::new();
    let (mut opaque, mut clear, mut all) = (0usize, 0usize, 0usize);
    let band = BORDER.min(width.div_ceil(2)).min(height.div_ceil(2));
    for y in 0..height {
        let edge_row = y < band || y >= height - band;
        for x in 0..width {
            if !(edge_row || x < band || x >= width - band) {
                continue;
            }
            let p = &data[(y * width + x) * 4..][..4];
            all += 1;
            if p[3] < 128 {
                clear += 1;
                continue;
            }
            opaque += 1;
            let group =
                (u32::from(p[0] >> 3) << 10) | (u32::from(p[1] >> 3) << 5) | u32::from(p[2] >> 3);
            let exact = (u32::from(p[0]) << 16) | (u32::from(p[1]) << 8) | u32::from(p[2]);
            let entry = groups.entry(group).or_default();
            entry.0 += 1;
            *entry.1.entry(exact).or_default() += 1;
        }
    }
    let see_through = if all > 0 {
        clear as f64 / all as f64
    } else {
        0.0
    };
    // Ties go to the smallest key, so the same picture always gives the same color.
    let best = groups
        .iter()
        .max_by(|a, b| a.1.0.cmp(&b.1.0).then(b.0.cmp(a.0)));
    let Some((_, (count, exact))) = best else {
        return (None, 0.0, see_through);
    };
    let top = exact
        .iter()
        .max_by(|a, b| a.1.cmp(b.1).then(b.0.cmp(a.0)))
        .map_or(0, |(e, _)| *e);
    let color = [(top >> 16) as u8, (top >> 8) as u8, top as u8];
    (Some(color), *count as f64 / opaque as f64, see_through)
}

/// keepInside: 1 for the pixels joined to the border whose channels are all within NEAR of the
/// background (4-neighbors), grown by RIM pixels (marked 2: the rim).
fn outside_mask(data: &[u8], width: usize, height: usize, bg: [u8; 3]) -> Vec<u8> {
    let total = width * height;
    let near = |index: usize| {
        let p = &data[index * 4..][..3];
        (0..3).all(|c| (i32::from(p[c]) - i32::from(bg[c])).abs() < NEAR)
    };
    let mut outside = vec![0u8; total];
    let mut queue = Vec::new();
    let seed = |index: usize, outside: &mut Vec<u8>, queue: &mut Vec<usize>| {
        if outside[index] == 0 && near(index) {
            outside[index] = 1;
            queue.push(index);
        }
    };
    for x in 0..width {
        seed(x, &mut outside, &mut queue);
        seed((height - 1) * width + x, &mut outside, &mut queue);
    }
    for y in 0..height {
        seed(y * width, &mut outside, &mut queue);
        seed(y * width + width - 1, &mut outside, &mut queue);
    }
    let mut head = 0;
    while head < queue.len() {
        let index = queue[head];
        head += 1;
        let x = index % width;
        if x > 0 {
            seed(index - 1, &mut outside, &mut queue);
        }
        if x < width - 1 {
            seed(index + 1, &mut outside, &mut queue);
        }
        if index >= width {
            seed(index - width, &mut outside, &mut queue);
        }
        if index < total - width {
            seed(index + width, &mut outside, &mut queue);
        }
    }
    let mut mask = outside;
    for _ in 0..RIM {
        let mut grown = mask.clone();
        for index in 0..total {
            if mask[index] != 0 {
                continue;
            }
            let x = index % width;
            if (x > 0 && mask[index - 1] != 0)
                || (x < width - 1 && mask[index + 1] != 0)
                || (index >= width && mask[index - width] != 0)
                || (index < total - width && mask[index + width] != 0)
            {
                grown[index] = 2;
            }
        }
        mask = grown;
    }
    mask
}

/// A rim pixel's nearest inside pixel (not outside, not rim) within RIM + 1 pixels.
fn nearest_inside(mask: &[u8], width: usize, height: usize, x: usize, y: usize) -> Option<usize> {
    let reach_most = (RIM + 1) as isize;
    for reach in 1..=reach_most {
        for dy in -reach..=reach {
            for dx in -reach..=reach {
                if dx.abs().max(dy.abs()) != reach {
                    continue;
                }
                let (nx, ny) = (x as isize + dx, y as isize + dy);
                if nx < 0 || ny < 0 || nx >= width as isize || ny >= height as isize {
                    continue;
                }
                let index = ny as usize * width + nx as usize;
                if mask[index] == 0 {
                    return Some(index);
                }
            }
        }
    }
    None
}

/// Color-to-alpha of RGBA pixels against `bg` (`colorToAlpha`): new RGBA (straight alpha) and the
/// shares of pixels now fully and partly see-through. Per channel, alpha is (p - bg) / (255 - bg)
/// above the background and (bg - p) / bg below it; the pixel's alpha is the largest, and its color
/// bg + (p - bg) / alpha. The file's own alpha is kept (multiplied). With keepInside only the
/// outside is cleared, and a rim pixel next to an inside one is matted against that inside color,
/// so a card's own fill in the rim stays opaque.
pub fn color_to_alpha(
    data: &[u8],
    width: usize,
    height: usize,
    bg: [u8; 3],
    keep_inside: bool,
) -> (Vec<u8>, f64, f64) {
    let total = width * height;
    let mut out = vec![0u8; total * 4];
    let outside = keep_inside.then(|| outside_mask(data, width, height, bg));
    let (mut clear, mut partial) = (0usize, 0usize);
    let to_byte = |v: f64| v.round().clamp(0.0, 255.0) as u8;
    for index in 0..total {
        let at = index * 4;
        let p = &data[at..at + 4];
        if outside.as_ref().is_some_and(|m| m[index] == 0) {
            out[at..at + 4].copy_from_slice(p);
        } else {
            let mut alpha: f64 = 0.0;
            for c in 0..3 {
                let difference = f64::from(p[c]) - f64::from(bg[c]);
                let share = if difference > 0.0 {
                    difference / (255.0 - f64::from(bg[c]))
                } else if difference < 0.0 {
                    -difference / f64::from(bg[c])
                } else {
                    0.0
                };
                alpha = alpha.max(share);
            }
            let inside = match &outside {
                Some(mask) if mask[index] == 2 => {
                    nearest_inside(mask, width, height, index % width, index / width)
                }
                _ => None,
            };
            if let Some(inside) = inside {
                let (mut along, mut length) = (0.0, 0.0);
                for c in 0..3 {
                    let toward = f64::from(data[inside * 4 + c]) - f64::from(bg[c]);
                    along += (f64::from(p[c]) - f64::from(bg[c])) * toward;
                    length += toward * toward;
                }
                if length > 0.0 && along / length > alpha {
                    alpha = along / length;
                }
            }
            let alpha = alpha.min(1.0);
            for c in 0..3 {
                out[at + c] = if alpha > 1e-4 {
                    to_byte(f64::from(bg[c]) + (f64::from(p[c]) - f64::from(bg[c])) / alpha)
                } else {
                    bg[c]
                };
            }
            out[at + 3] = to_byte(alpha * f64::from(p[3]));
        }
        match out[at + 3] {
            0 => clear += 1,
            255 => {}
            _ => partial += 1,
        }
    }
    (
        out,
        clear as f64 / total as f64,
        partial as f64 / total as f64,
    )
}

/// What clearing a picture found: the color cleared, where it came from, and the shares now fully
/// and partly see-through.
struct Cleared {
    color: String,
    from: &'static str,
    clear: f64,
    partial: f64,
}

/// Clears the background of image `file` into `target` (a PNG) (`clearImageBackground`). A border
/// that is not one flat color, or is already see-through, is refused with what to send.
fn clear_image(
    file: &Path,
    target: &Path,
    color: Option<&str>,
    keep_inside: bool,
) -> Result<Cleared, String> {
    let reader = image::ImageReader::open(file)
        .and_then(|r| r.with_guessed_format())
        .map_err(|e| format!("the picture could not be read: {e}"))?;
    let (width, height) = reader
        .into_dimensions()
        .map_err(|e| format!("the picture could not be read: {e}"))?;
    if width == 0 || height == 0 {
        return Err("the picture has no pixels.".into());
    }
    if u64::from(width) * u64::from(height) > MAX_PIXELS {
        return Err(format!(
            "the picture is {width}x{height}, over {} million pixels; crop it first.",
            MAX_PIXELS / 1_000_000
        ));
    }
    let picture = image::ImageReader::open(file)
        .and_then(|r| r.with_guessed_format())
        .map_err(|e| format!("the picture could not be read: {e}"))?
        .decode()
        .map_err(|e| format!("the picture could not be read: {e}"))?
        .into_rgba8();
    let (w, h) = (width as usize, height as usize);
    let data = picture.as_raw();
    let bg = match color {
        Some(given) => hex_color(given),
        None => {
            let (found, share, see_through) = border_color(data, w, h);
            if see_through >= 0.5 {
                return Err(format!(
                    "{}% of the picture's border is already see-through: its background is clear.",
                    (see_through * 100.0).round()
                ));
            }
            let found = found.unwrap_or([0, 0, 0]);
            if share < FLAT_SHARE {
                return Err(format!(
                    "the picture's border is not one flat color (its most common color {} covers {}% of it). Give color:\"#rrggbb\" for the background to clear, or use cut_out without engine for a photo's subject.",
                    hex(found),
                    (share * 100.0).round()
                ));
            }
            found
        }
    };
    let (out, clear, partial) = color_to_alpha(data, w, h, bg, keep_inside);
    image::save_buffer_with_format(
        target,
        &out,
        width,
        height,
        image::ExtendedColorType::Rgba8,
        image::ImageFormat::Png,
    )
    .map_err(|e| format!("the cleared picture could not be written: {e}"))?;
    Ok(Cleared {
        color: hex(bg),
        from: if color.is_some() { "given" } else { "border" },
        clear,
        partial,
    })
}

/// `runClearBackground`: clears the image layer's flat background and points the layer at the
/// cleared picture.
pub async fn apply(svc: &AgentService, doc: &Document, op: &Value) -> Result<Reached, String> {
    let scene_id = op.get("sceneId").and_then(Value::as_str).unwrap_or("");
    let layer_id = op.get("layerId").and_then(Value::as_str).unwrap_or("");
    let layer = doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .and_then(|s| s.layers.iter().find(|l| l.id == layer_id))
        .ok_or_else(|| format!("No layer \"{layer_id}\" in this scene."))?;
    let name = label(layer).to_string();
    let kind = layer.layer_type.as_str();
    if kind != "image" {
        return Err(format!(
            "engine \"color\" clears the flat background of an image layer, and \"{name}\" is a {kind} layer{}.",
            if kind == "video" {
                " (cut_out without engine finds a video's subject)"
            } else {
                ""
            }
        ));
    }
    let (media_id, file) = library_file(svc, layer)?;
    let record = svc.media().read_record(&media_id).ok().flatten();
    if record.as_ref().and_then(|r| r.mime.as_deref()) == Some("image/svg+xml") {
        return Err(format!(
            "\"{name}\" is an SVG drawing: its shapes already have their own transparency."
        ));
    }
    let color = op
        .get("color")
        .and_then(Value::as_str)
        .filter(|c| *c != "auto")
        .map(str::to_string);
    let keep_inside = op.get("keepInside") == Some(&json!(true));
    let file_name = record
        .as_ref()
        .and_then(|r| r.name.clone())
        .unwrap_or_else(|| name.clone());
    let made_name = format!("{} (clear).png", base_name(&file_name));

    // The cleared picture is kept by the file's size and modified time and the settings.
    let (bytes, modified) = file_stamp(&file);
    let key = cache_key(&json!({
        "clear": CLEAR_FORMAT, "file": [media_id, bytes, modified.to_string()],
        "color": color.as_deref().unwrap_or("border"), "keepInside": keep_inside,
    }));
    let cache_dir = svc.config().data_dir.join("cache").join("cutout");
    let saved_path = cache_dir.join(format!("{key}.json"));
    let saved: Option<Value> = std::fs::read_to_string(&saved_path)
        .ok()
        .and_then(|t| serde_json::from_str(&t).ok());
    let known = saved.as_ref().and_then(|s| {
        let id = s["mediaId"].as_str()?;
        svc.media().read_record(id).ok().flatten()
    });
    let (facts, made, cached) = match (saved, known) {
        (Some(s), Some(r)) => (s, r, true),
        _ => {
            let work = svc
                .config()
                .data_dir
                .join("cache")
                .join(format!(".clear-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
            let target = work.join("clear.png");
            let (source, to, given) = (file.clone(), target.clone(), color.clone());
            let cleared = tokio::task::spawn_blocking(move || {
                clear_image(&source, &to, given.as_deref(), keep_inside)
            })
            .await
            .map_err(|e| e.to_string())
            .and_then(|r| r);
            let cleared = match cleared {
                Ok(c) => c,
                Err(e) => {
                    let _ = std::fs::remove_dir_all(&work);
                    return Err(e);
                }
            };
            let imported = crate::media_import::import_for_project(
                svc,
                &target,
                Some(&made_name),
                Some(doc.id.clone()),
            )
            .await;
            let _ = std::fs::remove_dir_all(&work);
            let record = imported.map_err(|e| e.to_string())?.record;
            let facts = json!({
                "format": CLEAR_FORMAT, "mediaId": record.id, "color": cleared.color, "from": cleared.from,
                "clear": cleared.clear, "partial": cleared.partial,
            });
            std::fs::create_dir_all(&cache_dir).map_err(|e| e.to_string())?;
            let temp = cache_dir.join(format!(".{key}.tmp"));
            if std::fs::write(&temp, format!("{facts}\n")).is_ok() {
                let _ = std::fs::rename(&temp, &saved_path);
            }
            prune(&cache_dir, MAX_CACHED);
            (facts, record, false)
        }
    };
    let new_media =
        uploaded(&made).ok_or("The cleared picture's library record could not be read.")?;
    let mut media_by_id = HashMap::new();
    if let Some(prev) = record.as_ref().and_then(uploaded) {
        media_by_id.insert(prev.id.clone(), prev);
    }
    media_by_id.insert(new_media.id.clone(), new_media.clone());
    let ctx = OperationContext {
        media_by_id,
        ..Default::default()
    };
    let steps = [
        json!({ "type": "replace_media", "sceneId": scene_id, "layerId": layer_id, "mediaId": new_media.id }),
    ];
    let next = apply_operations(doc, &steps, &ctx)
        .map_err(|e| e.to_string())?
        .document;

    let cleared = facts["color"].as_str().unwrap_or("").to_string();
    let clear = facts["clear"].as_f64().unwrap_or(0.0);
    let partial = facts["partial"].as_f64().unwrap_or(0.0);
    let mut note = format!(
        "cut_out \"{name}\": cleared {cleared} ({}) and the layer now plays {} (color engine{}, {}% clear, {}% partly see-through{})",
        facts["from"].as_str().unwrap_or("border"),
        made.name.clone().unwrap_or_else(|| made_name.clone()),
        if keep_inside { ", keepInside" } else { "" },
        round(clear * 100.0, 1),
        round(partial * 100.0, 1),
        if cached { ", cached" } else { "" },
    );
    if clear < 0.01 {
        note.push_str(&format!(
            "; under 1% of the picture went fully clear: is {cleared} its background? Give color:\"#rrggbb\""
        ));
    }
    if !keep_inside && partial > PARTIAL_NOTE {
        note.push_str(&format!(
            "; {}% of the picture is now partly see-through (colors close to {cleared}, such as a card's fill); keepInside:true keeps everything inside the cleared outside opaque",
            (partial * 100.0).round()
        ));
    }
    Ok(Reached {
        document: next,
        notes: vec![note],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_flat_border_clears_and_keep_inside_keeps_a_cards_fill() {
        // A 12x12 white picture with a gray card (2..10) holding a white dot at its middle.
        let (w, h) = (12, 12);
        let mut data = vec![255u8; w * h * 4];
        for y in 2..10 {
            for x in 2..10 {
                let at = (y * w + x) * 4;
                let gray = if (5..7).contains(&x) && (5..7).contains(&y) {
                    255
                } else {
                    200
                };
                data[at..at + 3].copy_from_slice(&[gray, gray, gray]);
            }
        }
        let (bg, share, see_through) = border_color(&data, w, h);
        assert_eq!((bg, share, see_through), (Some([255, 255, 255]), 1.0, 0.0));
        let alpha = |out: &[u8], x: usize, y: usize| out[(y * w + x) * 4 + 3];
        // Plain color-to-alpha: the card goes faint and its white dot clear.
        let (plain, clear, partial) = color_to_alpha(&data, w, h, [255, 255, 255], false);
        assert_eq!((alpha(&plain, 0, 0), alpha(&plain, 5, 5)), (0, 0));
        assert!(alpha(&plain, 3, 3) < 60 && partial > 0.3, "{partial}");
        assert!(clear > 0.5, "{clear}");
        // keepInside: only the outside clears; the card stays opaque, its dot too.
        let (kept, _, _) = color_to_alpha(&data, w, h, [255, 255, 255], true);
        assert_eq!(
            (alpha(&kept, 0, 0), alpha(&kept, 3, 3), alpha(&kept, 5, 5)),
            (0, 255, 255)
        );
    }
}
