//! Two lines a full check keeps for the stop asks (the original's cropCounts and cropLine in
//! engine/quality/rules/footage.js, askLine and askShown in engine/quality/rules/ask.js): how
//! many shots show a narrow window of their file and how each was marked, and what the person's
//! ask points to and which shot shows it. The check saves them on the agent state's `checked`
//! (`cropLine`, `askLine`) for the revision it checked; the board ask prints them after its
//! headline while that revision stands.
//!
//! A look at a layer's source (look {mode:"source", layer}) is written down as the original's
//! recordSourceLook: `sourceLooks[layerId] = {src, at: [file seconds]}`, so a mark made after a
//! look counts as seen.

use kino_anim::{media_frame_state, media_playback_range, media_scene_time};
use kino_ops::world_matrix_of;
use kino_schema::{Layer, LayerType, Scene};
use serde_json::{Value, json};

use crate::board_look::sec;

/// A window under this share (%) of the file's width is narrow (footage.js NARROW_WINDOW).
const NARROW_WINDOW: f64 = 40.0;
/// A blur this strong is meant to be soft: not judged (SOFT_BLUR).
const SOFT_BLUR: f64 = 16.0;
/// The least of a subject a crop keeps in the frame (footage/layout.js SUBJECT_KEPT).
const SUBJECT_KEPT: f64 = 0.85;
/// A marked box counts for file times this close to it (BOX_REACH), and exactly at its moment
/// within SAME_MOMENT (sourceView.js).
const BOX_REACH: f64 = 0.5;
const SAME_MOMENT: f64 = 0.02;
/// A source look reaches a file second this far (LOOK_REACH).
const LOOK_REACH: f64 = 0.5;
/// A people sample this close to a moment stands for it (people.js SAMPLE_REACH).
const SAMPLE_REACH: f64 = 0.6;
/// A sample this close to a short shot's middle stands in when none falls in it (SALIENT_REACH).
const SALIENT_REACH: f64 = 0.5;
/// A box this close (% of the file) to a file edge reaches that edge (FILE_EDGE).
const FILE_EDGE: f64 = 1.0;
/// The seconds kept per layer, and the layers kept (recordSourceLook).
const MAX_LOOKS: usize = 40;
const MAX_LOOK_LAYERS: usize = 200;

/// The data key a source look carries to the call's bookkeeping write (service.rs).
pub(crate) const SOURCE_LOOK_KEY: &str = "sourceLookSeen";

// ---- crops (footage.js cropCounts, cropLine) ----------------------------------------------

/// How a scene's footage is cropped: shots that fill the frame, the narrow ones among them, and
/// how each narrow one was marked.
#[derive(Debug, Default, Clone, PartialEq)]
pub(crate) struct CropCounts {
    pub shots: usize,
    pub narrow: usize,
    pub seen: usize,
    pub parts: usize,
    pub unseen: usize,
    pub part_names: Vec<String>,
}

fn round(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}

/// The share (0 to 1) of `area` ([x, y, w, h]) inside `bounds` ([x0, y0, x1, y1]) (insideShare).
fn inside_share(area: [f64; 4], bounds: [f64; 4]) -> f64 {
    let [x, y, w, h] = area;
    let width = ((x + w).min(bounds[2]) - x.max(bounds[0])).max(0.0);
    let height = ((y + h).min(bounds[3]) - y.max(bounds[1])).max(0.0);
    if w > 0.0 && h > 0.0 {
        width * height / (w * h)
    } else {
        0.0
    }
}

// Sutherland-Hodgman: the part of a convex polygon inside 0..width x 0..height (clipToBox).
fn clip_to_box(polygon: &[(f64, f64)], width: f64, height: f64) -> Vec<(f64, f64)> {
    type Edge = (
        fn(&(f64, f64), f64) -> bool,
        fn(&(f64, f64), &(f64, f64), f64) -> f64,
    );
    let edges: [(Edge, f64); 4] = [
        ((|p, _| p.0 >= 0.0, |a, b, _| a.0 / (a.0 - b.0)), 0.0),
        ((|p, w| p.0 <= w, |a, b, w| (a.0 - w) / (a.0 - b.0)), width),
        ((|p, _| p.1 >= 0.0, |a, b, _| a.1 / (a.1 - b.1)), 0.0),
        ((|p, h| p.1 <= h, |a, b, h| (a.1 - h) / (a.1 - b.1)), height),
    ];
    let mut points = polygon.to_vec();
    for ((inside, share), limit) in edges {
        let mut kept = Vec::new();
        for (index, current) in points.iter().enumerate() {
            let previous = &points[(index + points.len() - 1) % points.len()];
            let (now_in, before_in) = (inside(current, limit), inside(previous, limit));
            if now_in != before_in {
                let s = share(previous, current, limit);
                kept.push((
                    previous.0 + (current.0 - previous.0) * s,
                    previous.1 + (current.1 - previous.1) * s,
                ));
            }
            if now_in {
                kept.push(*current);
            }
        }
        points = kept;
        if points.is_empty() {
            break;
        }
    }
    points
}

fn polygon_area(points: &[(f64, f64)]) -> f64 {
    let mut sum = 0.0;
    for (index, a) in points.iter().enumerate() {
        let b = points[(index + 1) % points.len()];
        sum += a.0 * b.1 - b.0 * a.1;
    }
    (sum / 2.0).abs()
}

/// Which part of the file the scene shows at scene time `t` (sourceView.js cropOnSource): the box
/// around the scene's corners on the file in % clamped to the file ([x0, y0, x1, y1]), and the
/// share of the scene the footage fills. The file is drawn inside the layer's box at its own
/// shape ("contain"). None when the layer has no size.
fn crop_on_source(
    scene: &Scene,
    layer: &Layer,
    t: f64,
    size: (f64, f64),
) -> Option<([f64; 4], f64)> {
    let evaluated = kino_anim::evaluate_scene(scene, t).ok()?;
    let at = evaluated.layers.iter().find(|item| item.id == layer.id)?;
    if !(at.width > 0.0 && at.height > 0.0) {
        return None;
    }
    let matrix = world_matrix_of(at, &evaluated.layers);
    let back = matrix.inverse()?;
    let scale = (at.width / size.0).min(at.height / size.1);
    let (pw, ph) = (size.0 * scale, size.1 * scale);
    let (px, py) = ((at.width - pw) / 2.0, (at.height - ph) / 2.0);
    let quad = [
        (0.0, 0.0),
        (scene.width, 0.0),
        (scene.width, scene.height),
        (0.0, scene.height),
    ]
    .map(|(x, y)| {
        let local = back.transform_point(x, y);
        ((local.x - px) / pw * 100.0, (local.y - py) / ph * 100.0)
    });
    let clamp = |value: f64| value.clamp(0.0, 100.0);
    let xs = quad.map(|p| p.0);
    let ys = quad.map(|p| p.1);
    let least = |list: [f64; 4]| list.into_iter().fold(f64::INFINITY, f64::min);
    let most = |list: [f64; 4]| list.into_iter().fold(f64::NEG_INFINITY, f64::max);
    let bounds = [
        clamp(least(xs)),
        clamp(least(ys)),
        clamp(most(xs)),
        clamp(most(ys)),
    ]
    .map(|value| round(value, 2));
    let corners = [(0.0, 0.0), (pw, 0.0), (pw, ph), (0.0, ph)].map(|(x, y)| {
        let p = matrix.transform_point(px + x, py + y);
        (p.x, p.y)
    });
    let area = polygon_area(&clip_to_box(&corners, scene.width, scene.height));
    let covers = (area / (scene.width * scene.height)).min(1.0);
    Some((bounds, round(covers, 3)))
}

/// The stretch of the file a layer plays, [from, to] in file seconds (playedStretch).
fn played_stretch(scene: &Scene, layer: &Layer) -> (f64, f64) {
    let range = media_playback_range(layer, scene.duration);
    let from = media_frame_state(layer, range.as_ref().map_or(0.0, |r| r.start)).source_time;
    let to = media_frame_state(layer, range.as_ref().map_or(scene.duration, |r| r.end)).source_time;
    (from, from.max(to))
}

/// The boxes of one people or subjects sample: [x, y, w, h] fractions and whether each is a
/// face (sampleBoxes with boxEntry): `subjects` when present, else `faces`.
fn sample_boxes(sample: &Value) -> Vec<([f64; 4], bool)> {
    let list = match sample.get("subjects").and_then(Value::as_array) {
        Some(list) => list,
        None => match sample.get("faces").and_then(Value::as_array) {
            Some(list) => list,
            None => return Vec::new(),
        },
    };
    let four = |list: &Vec<Value>| {
        (list.len() == 4).then(|| {
            let at = |i: usize| list[i].as_f64().unwrap_or(f64::NAN);
            [at(0), at(1), at(2), at(3)]
        })
    };
    list.iter()
        .filter_map(|entry| match entry.as_array() {
            Some(plain) => four(plain).map(|area| (area, true)),
            None => {
                let area = four(entry.get("box")?.as_array()?)?;
                Some((area, entry["kind"] != "saliency"))
            }
        })
        .collect()
}

fn time_of(sample: &Value) -> Option<f64> {
    sample
        .get("t")
        .and_then(Value::as_f64)
        .filter(|t| t.is_finite())
}

/// The sample nearest file second `at` within SAMPLE_REACH (peopleNear).
fn people_near<'a>(samples: impl Iterator<Item = &'a Value>, at: f64) -> Option<&'a Value> {
    let mut best: Option<(&Value, f64)> = None;
    for sample in samples {
        let Some(t) = time_of(sample) else { continue };
        let off = (t - at).abs();
        if off <= SAMPLE_REACH && best.is_none_or(|(_, seen)| off < seen) {
            best = Some((sample, off));
        }
    }
    best.map(|(sample, _)| sample)
}

/// Whether a face was found near file second `at` (facesAt is not empty).
fn face_at(samples: &[Value], at: f64) -> bool {
    people_near(samples.iter(), at)
        .is_some_and(|sample| sample_boxes(sample).iter().any(|(_, face)| *face))
}

/// Whether a box ([x, y, w, h] in %) is a subject, not the whole picture: the part inside the
/// file touches fewer than three file edges (faceKept is not null).
fn kept_box(whole: [f64; 4]) -> bool {
    let (x, y) = (whole[0].max(0.0), whole[1].max(0.0));
    let w = (whole[0] + whole[2]).min(100.0) - x;
    let h = (whole[1] + whole[3]).min(100.0) - y;
    let touching = [
        x <= FILE_EDGE,
        y <= FILE_EDGE,
        x + w >= 100.0 - FILE_EDGE,
        y + h >= 100.0 - FILE_EDGE,
    ]
    .iter()
    .filter(|edge| **edge)
    .count();
    touching < 3 && w > 0.0 && h > 0.0
}

/// Whether kino sees a subject at file second `second` of a shot with no face found (salientAt
/// is not null): a saliency box of the sample nearest it in the stretch the layer plays (with
/// none inside, the one nearest the stretch's middle), not the whole picture.
fn salient_at(samples: &[Value], second: f64, from: f64, to: f64) -> bool {
    let measured: Vec<&Value> = samples.iter().filter(|s| time_of(s).is_some()).collect();
    let mut stretch: Vec<&Value> = measured
        .iter()
        .copied()
        .filter(|s| time_of(s).is_some_and(|t| t >= from - 1e-6 && t <= to + 1e-6))
        .collect();
    if stretch.is_empty() {
        let middle = (from + to) / 2.0;
        let mut closest: Option<(&Value, f64)> = None;
        for sample in &measured {
            let off = time_of(sample).map_or(f64::INFINITY, |t| (t - middle).abs());
            if off <= SALIENT_REACH + (to - from) / 2.0
                && closest.is_none_or(|(_, seen)| off < seen)
            {
                closest = Some((sample, off));
            }
        }
        stretch = closest.map(|(sample, _)| vec![sample]).unwrap_or_default();
    }
    if stretch
        .iter()
        .any(|s| sample_boxes(s).iter().any(|(_, face)| *face))
    {
        return false;
    }
    people_near(stretch.into_iter(), second).is_some_and(|sample| {
        sample_boxes(sample)
            .into_iter()
            .any(|(area, face)| !face && kept_box(area.map(|v| v * 100.0)))
    })
}

/// Whether the agent looked at the file stretch [from, to] of `layer` (seenMark without shots):
/// a source look of the same file (or one made from it) at a second in the stretch, give or take
/// LOOK_REACH.
fn seen_mark(layer: &Layer, looks: &Value, from: f64, to: f64) -> bool {
    let Some(looks) = looks.as_object() else {
        return false;
    };
    looks.values().any(|look| {
        let same = look["src"] == layer.src.as_str()
            || look["also"]
                .as_array()
                .is_some_and(|also| also.iter().any(|src| src == layer.src.as_str()));
        same && look["at"].as_array().is_some_and(|list| {
            list.iter()
                .filter_map(Value::as_f64)
                .any(|at| at >= from - LOOK_REACH && at <= to + LOOK_REACH)
        })
    })
}

/// The mark ({at, box, part?}) nearest file time `at` within BOX_REACH, on the file the layer
/// plays now (markNear).
fn mark_near(layer: &Layer, at: f64) -> Option<([f64; 4], Option<String>)> {
    let set = layer.extra.get("subjectBoxes")?;
    if set["src"] != layer.src.as_str() {
        return None;
    }
    let boxes = set["boxes"].as_array()?;
    let at_of = |entry: &Value| entry["at"].as_f64().unwrap_or(f64::NAN);
    let entry = boxes
        .iter()
        .find(|entry| (at_of(entry) - at).abs() <= SAME_MOMENT + 1e-9)
        .or_else(|| {
            let mut best: Option<(&Value, f64)> = None;
            for entry in boxes {
                let off = (at_of(entry) - at).abs();
                if off <= BOX_REACH && best.is_none_or(|(_, seen)| off < seen) {
                    best = Some((entry, off));
                }
            }
            best.map(|(entry, _)| entry)
        })?;
    let list = entry["box"].as_array().filter(|list| list.len() == 4)?;
    let number = |i: usize| list[i].as_f64().unwrap_or(f64::NAN);
    let part = entry["part"]
        .as_str()
        .filter(|part| !part.is_empty())
        .map(String::from);
    Some(([number(0), number(1), number(2), number(3)], part))
}

/// How a scene's footage is cropped (cropCounts): enabled video layers that fill the frame (not
/// recordings, not blurred soft); of those, the narrow ones (a window at the middle of their shown
/// time under 40% of the file's width, with no face and no saliency box found there), each `seen`
/// (marked after a look), a `part` crop (marked as a part, such as "eyes") or `unseen`.
/// `sizes` gives a file's size by src, `samples` its saved people or subjects samples.
pub(crate) fn crop_counts(
    scene: &Scene,
    sizes: impl Fn(&str) -> Option<(f64, f64)>,
    looks: &Value,
    mut samples: impl FnMut(&str) -> Vec<Value>,
) -> CropCounts {
    let mut counts = CropCounts::default();
    for layer in &scene.layers {
        if layer.layer_type != LayerType::Video
            || !layer.visible
            || layer.recording.is_some()
            || layer.blur >= SOFT_BLUR
            || layer.src.is_empty()
        {
            continue;
        }
        let Some(size) = sizes(&layer.src).filter(|(w, h)| *w > 0.0 && *h > 0.0) else {
            continue;
        };
        let Some(range) = media_playback_range(layer, scene.duration) else {
            continue;
        };
        let time = (range.start + range.end) / 2.0;
        let Some((bounds, covers)) = crop_on_source(scene, layer, time, size) else {
            continue;
        };
        if covers < 0.9 {
            continue;
        }
        counts.shots += 1;
        if bounds[2] - bounds[0] >= NARROW_WINDOW {
            continue;
        }
        let second = media_frame_state(layer, time).source_time;
        let (from, to) = played_stretch(scene, layer);
        // The saved samples are read only for a narrow shot.
        let found = samples(&layer.src);
        if face_at(&found, second) || salient_at(&found, second, from, to) {
            continue;
        }
        counts.narrow += 1;
        let mark = if seen_mark(layer, looks, from, to) {
            mark_near(layer, second)
        } else {
            None
        };
        match mark {
            Some((area, _)) if inside_share(area, bounds) < SUBJECT_KEPT => counts.unseen += 1,
            None => counts.unseen += 1,
            Some((_, Some(part))) => {
                counts.parts += 1;
                if !counts.part_names.contains(&part) {
                    counts.part_names.push(part);
                }
            }
            Some((_, None)) => counts.seen += 1,
        }
    }
    counts
}

/// cropCounts as one line for a stop ask, or "" when no shot is narrow (cropLine).
pub(crate) fn crop_line(counts: &CropCounts) -> String {
    if counts.narrow == 0 {
        return String::new();
    }
    let mut parts = Vec::new();
    if counts.seen > 0 {
        parts.push(format!("{} marked after a look", counts.seen));
    }
    if counts.parts > 0 {
        let names: Vec<&str> = counts
            .part_names
            .iter()
            .take(3)
            .map(String::as_str)
            .collect();
        parts.push(format!(
            "{} part {} ({})",
            counts.parts,
            if counts.parts == 1 { "crop" } else { "crops" },
            names.join(", ")
        ));
    }
    if counts.unseen > 0 {
        parts.push(format!("{} not looked at", counts.unseen));
    }
    format!(
        "Crops: {} of {} shots show under {NARROW_WINDOW}% of their file's width: {}.",
        counts.narrow,
        counts.shots,
        parts.join(", ")
    )
}

// ---- the ask (ask.js askLine) --------------------------------------------------------------

/// Whether `title` holds `word` as a whole word, any case (hasWord).
fn has_word(title: &str, word: &str) -> bool {
    let (title, word) = (title.to_lowercase(), word.to_lowercase());
    if word.is_empty() {
        return false;
    }
    let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
    title.match_indices(&word).any(|(at, _)| {
        edge(title[..at].chars().next_back()) && edge(title[at + word.len()..].chars().next())
    })
}

/// The origin words, most shared first (originWords): (word, count, of).
fn origin_words(origin: &Value) -> Vec<(String, f64, f64)> {
    let mut words: Vec<(String, f64, f64)> = origin["words"]
        .as_array()
        .map(|list| {
            list.iter()
                .filter_map(|entry| {
                    let word = entry["word"].as_str().filter(|word| !word.is_empty())?;
                    Some((
                        word.to_string(),
                        entry["count"].as_f64().unwrap_or(0.0),
                        entry["of"].as_f64().unwrap_or(f64::NAN),
                    ))
                })
                .collect()
        })
        .unwrap_or_default();
    // A stable sort, as the original's.
    words.sort_by(|a, b| b.1.total_cmp(&a.1));
    words
}

/// The video layers a scene plays (enabled, shown, with a file).
fn shown_video(scene: &Scene) -> impl Iterator<Item = &Layer> {
    scene.layers.iter().filter(|layer| {
        layer.layer_type == LayerType::Video
            && !layer.src.is_empty()
            && kino_audio_plan::common::layer_enabled(layer)
            && layer.visible
    })
}

/// The scene second at which `layer` plays file second `at`, or None when its play range never does.
fn scene_second(scene: &Scene, layer: &Layer, at: f64) -> Option<f64> {
    let range = media_playback_range(layer, scene.duration)?;
    let time = media_scene_time(layer, at)?;
    (time >= range.start - 0.05 && time <= range.end + 0.05)
        .then(|| time.clamp(range.start, range.end))
}

/// The shot that shows the ask (askShown): a shows mark naming one of `words` on a video layer
/// the scene plays, at a file second the layer plays and a source look of that layer and file saw.
fn ask_shown<'a>(scene: &'a Scene, words: &[String], looks: &Value) -> Option<(&'a Layer, f64)> {
    for layer in shown_video(scene) {
        let Some(shows) = layer.extra.get("askShows") else {
            continue;
        };
        if shows["src"] != layer.src.as_str() {
            continue;
        }
        let look = &looks[layer.id.as_str()];
        if look["src"] != layer.src.as_str() {
            continue;
        }
        let looked: Vec<f64> = look["at"]
            .as_array()
            .map(|list| list.iter().filter_map(Value::as_f64).collect())
            .unwrap_or_default();
        for mark in shows["marks"].as_array().into_iter().flatten() {
            let what = mark["what"].as_str().unwrap_or("");
            let Some(at) = mark["at"].as_f64() else {
                continue;
            };
            if !words.iter().any(|word| has_word(what, word))
                || !looked.iter().any(|seen| (seen - at).abs() <= LOOK_REACH)
            {
                continue;
            }
            if let Some(t) = scene_second(scene, layer, at) {
                return Some((layer, t));
            }
        }
    }
    None
}

fn js_number(value: f64) -> String {
    if value.is_nan() {
        "NaN".to_string()
    } else {
        crate::board_look::num(value)
    }
}

/// One line for the storyboard ask (askLine): what the person's ask points to and which shot
/// shows it. `board` (the storyboard's shots as (cue, dur)) names the shot number. "" without an
/// origin word or a video layer, or when the person's own footage is the footage (`own`);
/// `waived` is an ask_unmet waiver's reason on the scene.
pub(crate) fn ask_line(
    scene: &Scene,
    origin: &Value,
    looks: &Value,
    board: Option<&[(f64, f64)]>,
    own: bool,
    waived: Option<&str>,
) -> String {
    let words = origin_words(origin);
    if words.is_empty() || shown_video(scene).next().is_none() || own {
        return String::new();
    }
    let (word, count, of) = &words[0];
    let known = format!(
        "\"{word}\" (in {} of {} titles about what you asked for)",
        js_number(*count),
        js_number(*of)
    );
    if let Some(reason) = waived {
        let cut: String = reason.chars().take(80).collect();
        return format!("Your ask points to {known}: not shown, on purpose ({cut}).");
    }
    let names: Vec<String> = words.iter().map(|entry| entry.0.clone()).collect();
    let Some((layer, t)) = ask_shown(scene, &names, looks) else {
        return format!("Your ask points to {known}: no shot is marked as showing it yet.");
    };
    let t = (t * 100.0).round() / 100.0;
    let index = board.and_then(|shots| {
        shots
            .iter()
            .position(|(cue, dur)| t >= cue - 1e-6 && t < cue + dur + 1e-6)
    });
    let who = match index {
        Some(index) => format!("shot {}", index + 1),
        None if !layer.name.is_empty() => layer.name.clone(),
        None => layer.id.clone(),
    };
    format!(
        "Your ask points to {known}: {who} shows it at {} s.",
        sec(t)
    )
}

// ---- source looks (service-look-clips.mjs recordSourceLook) --------------------------------

/// Writes down a look at `layer_id`'s source at file second `at` on the agent state's
/// `sourceLooks`: the last 40 seconds per layer, at most 200 layers (the oldest dropped).
pub(crate) fn record_source_look(
    extra: &mut std::collections::BTreeMap<String, Value>,
    seen: &Value,
) {
    let (Some(layer), Some(src), Some(at)) = (
        seen["layerId"].as_str(),
        seen["src"].as_str(),
        seen["at"].as_f64(),
    ) else {
        return;
    };
    let looks = extra
        .entry("sourceLooks".to_string())
        .or_insert_with(|| json!({}));
    if !looks.is_object() {
        *looks = json!({});
    }
    let Some(map) = looks.as_object_mut() else {
        return;
    };
    let mut before: Vec<Value> = match map.remove(layer) {
        Some(old) if old["src"] == src => old["at"].as_array().cloned().unwrap_or_default(),
        _ => Vec::new(),
    };
    before.push(json!(at));
    let skip = before.len().saturating_sub(MAX_LOOKS);
    // The map keeps keys sorted, so each layer carries the order it was last looked at in (`n`).
    let order = |look: &Value| look["n"].as_u64().unwrap_or(0);
    let n = map.values().map(order).max().map_or(1, |most| most + 1);
    map.insert(
        layer.to_string(),
        json!({ "src": src, "at": before.split_off(skip), "n": n }),
    );
    while map.len() > MAX_LOOK_LAYERS {
        let Some(oldest) = map
            .iter()
            .min_by_key(|(_, look)| order(look))
            .map(|(id, _)| id.clone())
        else {
            break;
        };
        map.remove(&oldest);
    }
}

/// The record a look at `layer`'s source carries (the file second at scene time `t`), or None
/// for a layer that is not a video.
pub(crate) fn source_look_seen(layer: &Layer, t: f64) -> Option<Value> {
    (layer.layer_type == LayerType::Video && !layer.src.is_empty()).then(|| {
        json!({
            "layerId": layer.id,
            "src": layer.src,
            "at": round(media_frame_state(layer, t).source_time, 3),
        })
    })
}

/// Both lines for the video scene of `doc` as the check keeps them: (cropLine, askLine).
pub(crate) fn check_lines(
    svc: &crate::AgentService,
    doc: &kino_schema::Document,
    state: &kino_store::AgentState,
    sizes: &std::collections::BTreeMap<String, kino_quality::MediaSize>,
    codes: &kino_store::AgentCodes,
) -> (String, String) {
    let Some(scene) = crate::check_facts::video_scene(doc) else {
        return (String::new(), String::new());
    };
    let empty = json!({});
    let looks = state.extra.get("sourceLooks").unwrap_or(&empty);
    let counts = crop_counts(
        scene,
        |src| sizes.get(src).map(|size| (size.width, size.height)),
        looks,
        |src| {
            kino_store::parse_media_source(src)
                .map(|parsed| {
                    crate::frame_shot_op::saved_samples(&svc.media().media_path(&parsed.id))
                })
                .and_then(|samples| samples.as_array().cloned())
                .unwrap_or_default()
        },
    );
    let origin = state.extra.get("origin").unwrap_or(&Value::Null);
    let ask = if origin_words(origin).is_empty() {
        String::new()
    } else {
        // The person's own footage: a video the scene plays that kino did not find.
        let own = doc
            .scenes
            .iter()
            .flat_map(|scene| &scene.layers)
            .filter(|layer| layer.layer_type == LayerType::Video && !layer.src.is_empty())
            .any(|layer| {
                kino_store::parse_media_source(&layer.src)
                    .and_then(|parsed| svc.media().read_record(&parsed.id).ok().flatten())
                    .is_none_or(|record| {
                        record
                            .extra
                            .get("footage")
                            .is_none_or(|found| found.is_null() || *found == Value::Bool(false))
                    })
            });
        let code = crate::refs::ref_name(&scene.id, codes);
        let waived = doc.check_waivers.iter().flatten().find(|waiver| {
            waiver.code == "ask_unmet"
                && (waiver.target == "*"
                    || waiver.target == scene.id
                    || waiver.target == scene.name
                    || waiver.target == code)
        });
        let board: Option<Vec<(f64, f64)>> = doc.board.as_ref().map(|board| {
            board
                .shots
                .iter()
                .map(|shot| (shot.cue, shot.dur))
                .collect()
        });
        ask_line(
            scene,
            origin,
            looks,
            board.as_deref(),
            own,
            waived.map(|waiver| waiver.reason.as_str()),
        )
    };
    (crop_line(&counts), ask)
}
