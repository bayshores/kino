//! How one shot sits in the frame (`engine/footage/layout.js`, the parts a plan reads): fill,
//! blur-fill, or a screen recording over a camera shot.

use super::input::Clip;
use super::json::J;
use super::{jmax, jmin, max_of, min_of, whole};
use crate::formats::safe_area;
use serde_json::Value;

/// `shapeOf(width, height)`.
pub fn shape_of(width: f64, height: f64) -> &'static str {
    let ratio = width / jmax(1.0, height);
    if ratio > 1.15 {
        "landscape"
    } else if ratio < 0.87 {
        "portrait"
    } else {
        "square"
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Rect {
    pub fn to_json(&self) -> J {
        J::obj([
            ("x", J::Num(self.x)),
            ("y", J::Num(self.y)),
            ("width", J::Num(self.width)),
            ("height", J::Num(self.height)),
        ])
    }
}

/// `coverBox(source, frame, {focus, zoom, target})`.
pub fn cover_box(
    source: (f64, f64),
    frame: (f64, f64),
    focus: Option<[f64; 2]>,
    zoom: f64,
    target: [f64; 2],
) -> Rect {
    let scale = jmax(frame.0 / source.0, frame.1 / source.1) * zoom;
    let width = source.0 * scale;
    let height = source.1 * scale;
    let [fx, fy] = focus.unwrap_or([0.5, 0.5]);
    let [tx, ty] = if focus.is_some() { target } else { [0.5, 0.5] };
    let x = jmin(0.0, jmax(frame.0 - width, frame.0 * tx - fx * width));
    let y = jmin(0.0, jmax(frame.1 - height, frame.1 * ty - fy * height));
    Rect {
        x: whole(x),
        y: whole(y),
        width: whole(width),
        height: whole(height),
    }
}

/// `fitBox(source, area, {align})`.
pub fn fit_box(source: (f64, f64), area: Rect, align: f64) -> Rect {
    let scale = jmin(area.width / source.0, area.height / source.1);
    let width = source.0 * scale;
    let height = source.1 * scale;
    Rect {
        x: whole(area.x + (area.width - width) * align),
        y: whole(area.y + (area.height - height) / 2.0),
        width: whole(width),
        height: whole(height),
    }
}

/// `SCREEN_NAME.test(name)`: /screen|recording|\brec\b|capture|screencast/i.
fn screen_name(name: &str) -> bool {
    let lower = name.to_ascii_lowercase();
    lower.contains("screen")
        || lower.contains("recording")
        || lower.contains("capture")
        || lower
            .split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .any(|run| run == "rec")
}

/// `isScreenRecording(clip)`.
pub fn is_screen_recording(clip: &Clip) -> bool {
    if screen_name(clip.name.as_deref().unwrap_or("")) {
        return true;
    }
    let measured: Vec<usize> = clip.samples.iter().filter_map(|s| s.text).collect();
    if measured.is_empty() {
        return false;
    }
    let lines = measured.iter().fold(0.0, |sum, n| sum + *n as f64) / measured.len() as f64;
    lines >= 4.0 && shape_of(clip.width, clip.height) != "landscape"
}

const FACE_AREA: f64 = 0.004;
const SAMPLE_REACH: f64 = 0.5;

/// `boxEntry(entry)`: a box and whether it is a face.
pub(crate) fn box_entry(entry: &Value) -> Option<([f64; 4], bool)> {
    let read = |list: &Vec<Value>| {
        let at = |i: usize| list[i].as_f64().unwrap_or(f64::NAN);
        [at(0), at(1), at(2), at(3)]
    };
    if let Some(list) = entry.as_array() {
        return (list.len() == 4).then(|| (read(list), true));
    }
    let list = entry.get("box")?.as_array()?;
    if list.len() != 4 {
        return None;
    }
    Some((
        read(list),
        entry.get("kind").and_then(Value::as_str) != Some("saliency"),
    ))
}

/// Where the eye goes with no face: its box and center.
#[derive(Debug, Clone, Copy)]
pub struct Salient {
    pub bx: [f64; 4],
    pub center: [f64; 2],
}

/// `subjectsIn(samples, from, to)`: the face center, else where the eye goes.
pub fn subjects_in(samples: &Value, from: f64, to: f64) -> (Option<[f64; 2]>, Option<Salient>) {
    let seen = subjects_seen(samples, from, to);
    (seen.face, seen.salient)
}

/// All `subjectsIn` answers: the face center and the union of the face boxes, else where the eye goes.
#[derive(Debug, Clone, Copy, Default)]
pub struct Seen {
    pub face: Option<[f64; 2]>,
    pub face_box: Option<[f64; 4]>,
    pub salient: Option<Salient>,
}

/// `subjectsIn(samples, from, to)` with its `faceBox`.
pub fn subjects_seen(samples: &Value, from: f64, to: f64) -> Seen {
    let measured: Vec<&Value> = samples
        .as_array()
        .into_iter()
        .flatten()
        .filter(|s| {
            (s.get("subjects").is_some_and(Value::is_array)
                || s.get("faces").is_some_and(Value::is_array))
                && s.get("t")
                    .and_then(Value::as_f64)
                    .is_some_and(f64::is_finite)
        })
        .collect();
    let t = |s: &Value| s.get("t").and_then(Value::as_f64).unwrap_or(f64::NAN);
    let mut near: Vec<&Value> = measured
        .iter()
        .copied()
        .filter(|s| t(s) >= from - 1e-6 && t(s) <= to + 1e-6)
        .collect();
    if near.is_empty() {
        let middle = (from + to) / 2.0;
        let mut closest: Option<&Value> = None;
        for sample in &measured {
            if closest.is_none_or(|best| (t(sample) - middle).abs() < (t(best) - middle).abs()) {
                closest = Some(sample);
            }
        }
        if let Some(closest) = closest
            && (t(closest) - middle).abs() <= SAMPLE_REACH + (to - from) / 2.0
        {
            near = vec![closest];
        }
    }
    let entries: Vec<([f64; 4], bool)> = near
        .iter()
        .flat_map(|s| {
            let list = match s.get("subjects").filter(|v| v.is_array()) {
                Some(subjects) => subjects,
                None => s.get("faces").unwrap_or(&Value::Null),
            };
            list.as_array()
                .into_iter()
                .flatten()
                .filter_map(box_entry)
                .collect::<Vec<_>>()
        })
        .collect();
    let faces: Vec<[f64; 4]> = entries
        .iter()
        .filter(|(b, face)| *face && b[2] * b[3] >= FACE_AREA)
        .map(|(b, _)| *b)
        .collect();
    if !faces.is_empty() {
        let (mut x, mut y, mut weight) = (0.0, 0.0, 0.0);
        for [left, top, w, h] in &faces {
            let size = w * h;
            x += (left + w / 2.0) * size;
            y += (top + h / 2.0) * size;
            weight += size;
        }
        let left = min_of(faces.iter().map(|b| b[0]));
        let top = min_of(faces.iter().map(|b| b[1]));
        let right = max_of(faces.iter().map(|b| b[0] + b[2]));
        let bottom = max_of(faces.iter().map(|b| b[1] + b[3]));
        return Seen {
            face: Some([x / weight, y / weight]),
            face_box: Some([left, top, right - left, bottom - top]),
            salient: None,
        };
    }
    let eye: Vec<[f64; 4]> = entries
        .iter()
        .filter(|(_, face)| !*face)
        .map(|(b, _)| *b)
        .collect();
    if eye.is_empty() {
        return Seen::default();
    }
    let left = min_of(eye.iter().map(|b| b[0]));
    let top = min_of(eye.iter().map(|b| b[1]));
    let right = max_of(eye.iter().map(|b| b[0] + b[2]));
    let bottom = max_of(eye.iter().map(|b| b[1] + b[3]));
    Seen {
        face: None,
        face_box: None,
        salient: Some(Salient {
            bx: [left, top, right - left, bottom - top],
            center: [(left + right) / 2.0, (top + bottom) / 2.0],
        }),
    }
}

/// `SUBJECT_KEPT`: the least of a subject a crop keeps in the frame (crop_no_subject reads it too).
pub const SUBJECT_KEPT: f64 = 0.85;

/// `shareIn(a, b)`: the share of box `a` inside box `b`, both [x, y, w, h] in the same units.
pub fn share_in(a: [f64; 4], b: [f64; 4]) -> f64 {
    let width = jmax(0.0, jmin(a[0] + a[2], b[0] + b[2]) - jmax(a[0], b[0]));
    let height = jmax(0.0, jmin(a[1] + a[3], b[1] + b[3]) - jmax(a[1], b[1]));
    if a[2] > 0.0 && a[3] > 0.0 {
        (width * height) / (a[2] * a[3])
    } else {
        0.0
    }
}

/// `markHoldsSalient(mark, salient)`: a mark without a part holds SUBJECT_KEPT of the saliency box
/// it is near, or does not touch it.
pub fn mark_holds_salient(mark: [f64; 4], salient: [f64; 4]) -> bool {
    share_in(mark, salient) == 0.0 || share_in(salient, mark) >= SUBJECT_KEPT
}

// Geometry an animation may carry: a backdrop copy keeps only the other keys (fades).
const GEOMETRY: [&str; 7] = ["x", "y", "width", "height", "scaleX", "scaleY", "rotation"];

/// `backdropAnimation(animation, opacity)`: an animation of a layer for its blurred copy, fades
/// scaled to the copy's opacity, its place and size left out; None when nothing is left.
pub fn backdrop_animation(animation: &Value, opacity: f64) -> Option<Value> {
    let keep = |values: &Value| -> Value {
        let entries: Vec<(String, Value)> = match values {
            Value::Object(map) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            Value::Array(list) => list
                .iter()
                .enumerate()
                .map(|(i, v)| (i.to_string(), v.clone()))
                .collect(),
            other => return other.clone(),
        };
        let mut out = serde_json::Map::new();
        for (key, value) in entries {
            if GEOMETRY.contains(&key.as_str()) {
                continue;
            }
            let value = match value.as_f64() {
                Some(number) if key == "opacity" && number.is_finite() => {
                    serde_json::json!(super::round_to(number * opacity, 3))
                }
                _ => value,
            };
            out.insert(key, value);
        }
        Value::Object(out)
    };
    let mut copy = animation.as_object().cloned().unwrap_or_default();
    if let Some(id) = animation.get("id").filter(|id| truthy(id)) {
        let id = match id {
            Value::String(text) => text.clone(),
            other => other.to_string(),
        };
        copy.insert("id".into(), Value::String(format!("{id}-blur")));
    }
    for key in ["from", "to"] {
        if let Some(values) = animation.get(key) {
            copy.insert(key.into(), keep(values));
        }
    }
    let has_keys = |value: Option<&Value>| match value {
        Some(Value::Object(map)) => !map.is_empty(),
        Some(Value::String(text)) => !text.is_empty(),
        _ => false,
    };
    (has_keys(copy.get("from")) || has_keys(copy.get("to"))).then_some(Value::Object(copy))
}

/// JS truthiness of a JSON value.
fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(flag) => *flag,
        Value::Number(number) => number.as_f64().is_some_and(|n| n != 0.0 && !n.is_nan()),
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

/// `cropPastMarks(box, marks, frame, size, aim, zoomMost)`: a fill crop moved or zoomed so the
/// marks burned into the file are outside the window. None when no mark shows in the crop, else
/// `{box | null, marks: {out, kept?, zoom?}}`.
pub fn crop_past_marks(
    bx: Rect,
    marks: &[Value],
    frame: (f64, f64),
    size: (f64, f64),
    aim: Option<[f64; 4]>,
    zoom_most: f64,
) -> Option<Value> {
    use super::burned::{MARK_PAD, SIDES, crop_past, mark_box, padded_mark};
    use serde_json::json;
    let window_of = |b: Rect| {
        let left = -b.x / b.width;
        let top = -b.y / b.height;
        [
            left,
            top,
            left + frame.0 / b.width,
            top + frame.1 / b.height,
        ]
    };
    let shows = |bounds: [f64; 4]| {
        marks.iter().any(|mark| {
            mark.get("box").is_some_and(Value::is_array)
                && mark_box(mark).is_some_and(|m| {
                    share_in(
                        padded_mark(m, MARK_PAD),
                        [
                            bounds[0],
                            bounds[1],
                            bounds[2] - bounds[0],
                            bounds[3] - bounds[1],
                        ],
                    ) > 0.0
                })
        })
    };
    let before = window_of(bx);
    if !shows(before) {
        return None;
    }
    let center = [(before[0] + before[2]) / 2.0, (before[1] + before[3]) / 2.0];
    let Some(fit) = crop_past(
        marks,
        frame,
        size,
        center,
        bx.width / size.0,
        &SIDES,
        MARK_PAD,
    ) else {
        return Some(json!({"box": null, "marks": {"out": false, "kept": "zoom"}}));
    };
    let after = window_of(Rect {
        x: fit.x,
        y: fit.y,
        width: fit.width,
        height: fit.height,
    });
    if fit.zoom > zoom_most + 1e-9 {
        return Some(
            json!({"box": null, "marks": {"out": false, "kept": "zoom", "zoom": fit.zoom}}),
        );
    }
    if let Some(aim) = aim
        && share_in(
            aim,
            [after[0], after[1], after[2] - after[0], after[3] - after[1]],
        ) < SUBJECT_KEPT
    {
        return Some(
            json!({"box": null, "marks": {"out": false, "kept": "face", "zoom": fit.zoom}}),
        );
    }
    Some(json!({
        "box": {"x": fit.x, "y": fit.y, "width": fit.width, "height": fit.height},
        "marks": {"out": true, "zoom": fit.zoom},
    }))
}

/// A camera shot behind a screen recording.
pub struct Partner {
    pub width: f64,
    pub height: f64,
    pub focus: Option<[f64; 2]>,
}

/// A shot's layout: its kind, whether its parts stay separate layers, and the boxes.
#[derive(Debug, Clone)]
pub struct Layout {
    pub kind: &'static str,
    pub loose: bool,
    pub json: J,
}

/// `shotLayout(clip, frame, {focus, subject, salient, partner, side, zoom, captions})`.
#[allow(clippy::too_many_arguments)]
pub fn shot_layout(
    clip: &Clip,
    frame: (f64, f64),
    focus: Option<[f64; 2]>,
    subject: Option<[f64; 4]>,
    salient: Option<Salient>,
    partner: Option<&Partner>,
    side: u8,
    zoom: f64,
    captions: bool,
) -> Layout {
    let outer = safe_area(frame.0, frame.1);
    let inset = whole(0.02 * jmin(frame.0, frame.1));
    let safe = Rect {
        x: outer.x + inset,
        y: outer.y + inset,
        width: outer.width - 2.0 * inset,
        height: outer.height - 2.0 * inset,
    };
    let or = |value: f64, other: f64| {
        if value == 0.0 || value.is_nan() {
            other
        } else {
            value
        }
    };
    let source = (or(clip.width, frame.0), or(clip.height, frame.1));
    let frame_shape = shape_of(frame.0, frame.1);
    let clip_shape = shape_of(source.0, source.1);
    let radius = whole(jmin(frame.0, frame.1) * 0.03);
    let screen = clip.kind == "screen";
    if screen && let Some(partner) = partner.filter(|_| frame_shape != "portrait") {
        let height = safe.height;
        let width = height * source.0 / source.1;
        let center = if side == 1 {
            frame.0 * 0.68
        } else {
            frame.0 * 0.32
        };
        let x = jmin(
            safe.x + safe.width - width,
            jmax(safe.x, center - width / 2.0),
        );
        let main = Rect {
            x: whole(x),
            y: safe.y,
            width: whole(width),
            height: whole(height),
        };
        let target = [if side == 1 { 0.3 } else { 0.7 }, 0.42];
        let behind = cover_box(
            (partner.width, partner.height),
            frame,
            partner.focus,
            1.04,
            target,
        );
        return Layout {
            kind: "screen-over",
            loose: false,
            json: J::obj([
                ("kind", J::from("screen-over")),
                ("radius", J::Num(radius)),
                ("main", main.to_json()),
                ("partner", J::obj([("box", behind.to_json())])),
            ]),
        };
    }
    let same_shape = clip_shape == frame_shape
        || (clip_shape == "square" && frame_shape != "portrait" && !screen);
    let keeps = jmin(1.0, (frame.0 / frame.1) / (source.0 / source.1));
    let keeps_height = jmin(1.0, (source.0 / source.1) / (frame.0 / frame.1));
    let aim = subject.or(salient.map(|s| s.bx));
    let subject_fits =
        aim.is_some_and(|aim| !screen && aim[2] <= keeps * 0.85 && aim[3] <= keeps_height * 0.85);
    if same_shape
        || subject_fits
        || (focus.is_some() && !screen && keeps >= 0.4 && frame_shape == "portrait")
    {
        let center = focus.or(if subject.is_none() {
            salient.map(|s| s.center)
        } else {
            None
        });
        let target = if aim.is_some() {
            [0.5, 0.5]
        } else {
            [0.5, 0.42]
        };
        let main = cover_box(source, frame, center, zoom, target);
        return Layout {
            kind: "fill",
            loose: false,
            json: J::obj([
                ("kind", J::from("fill")),
                ("radius", J::Num(0.0)),
                ("main", main.to_json()),
            ]),
        };
    }
    let reach = if captions { 0.3 } else { 0.18 };
    let align = if frame_shape == "portrait" {
        0.5
    } else if side == 1 {
        0.5 + reach
    } else {
        0.5 - reach
    };
    let mut area = safe;
    if captions && (clip_shape == "landscape" || frame_shape == "portrait") {
        area.height = whole(safe.height * 0.74);
    }
    let card = fit_box(
        source,
        area,
        if clip_shape == "landscape" {
            0.5
        } else {
            align
        },
    );
    let back = cover_box(source, frame, None, 1.12, [0.5, 0.42]);
    let mut backdrop = back.to_json();
    backdrop.set("blur", J::Num(whole(0.03 * jmax(frame.0, frame.1))));
    backdrop.set("opacity", J::Num(0.45));
    Layout {
        kind: "blur-fill",
        loose: captions,
        json: J::obj([
            ("kind", J::from("blur-fill")),
            ("radius", J::Num(radius)),
            ("loose", J::Bool(captions)),
            ("main", card.to_json()),
            ("backdrop", backdrop),
        ]),
    }
}

/// A box `{x, y, width, height}` of a layout as a [`Rect`].
fn rect_of(value: Option<&J>) -> Rect {
    let at = |key: &str| match value.and_then(|v| v.get(key)) {
        Some(J::Num(number)) => *number,
        _ => f64::NAN,
    };
    Rect {
        x: at("x"),
        y: at("y"),
        width: at("width"),
        height: at("height"),
    }
}

/// `layer.name || layer.id`.
fn layer_name(layer: &Value) -> String {
    match layer.get("name").filter(|name| truthy(name)) {
        Some(Value::String(name)) => name.clone(),
        Some(other) => other.to_string(),
        None => match layer.get("id") {
            Some(Value::String(id)) => id.clone(),
            Some(other) => other.to_string(),
            None => "undefined".into(),
        },
    }
}

/// The file seconds [from, to] a layer plays in a scene of `duration` seconds.
fn played_stretch(layer: &Value, duration: f64) -> (f64, f64) {
    use kino_anim::playback::{media_frame_state, media_playback_range};
    let Ok(typed) = serde_json::from_value::<kino_schema::Layer>(layer.clone()) else {
        return (0.0, duration);
    };
    let range = media_playback_range(&typed, duration);
    let from = media_frame_state(&typed, range.as_ref().map_or(0.0, |r| r.start)).source_time;
    let end = range.as_ref().map_or(duration, |r| r.end);
    (from, jmax(from, media_frame_state(&typed, end).source_time))
}

/// `frameShot(scene, layer, {size, samples, taken, marks, zoomMost})`: kino's own shot layout for
/// a video layer placed by hand. `layer` is one of `scene.layers`. Answers `{kind, on, patch,
/// backdrop, marks?}`, or the original's sentence when the layer cannot be framed.
pub fn frame_shot(
    scene: &Value,
    layer: &Value,
    size: Option<(f64, f64)>,
    samples: &Value,
    taken: &std::collections::HashSet<String>,
    burned_marks: &[Value],
    zoom_most: f64,
) -> Result<Value, String> {
    use super::moments::marked_subject;
    use serde_json::json;
    let name = layer_name(layer);
    let kind = layer.get("type").and_then(Value::as_str).unwrap_or("");
    if kind != "video" {
        let article = if kind.starts_with(['a', 'e', 'i', 'o', 'u']) {
            "an"
        } else {
            "a"
        };
        return Err(format!(
            "frame needs a video layer; {name} is {article} {kind} layer."
        ));
    }
    if layer.get("parentId").is_some_and(truthy) {
        return Err(format!(
            "{name} is inside a group: frame works on a layer of the scene itself (take it out of the group, or frame the group's footage before grouping)."
        ));
    }
    let Some(size) = size.filter(|(w, h)| *w > 0.0 && *h > 0.0) else {
        return Err(format!(
            "frame needs the size of {name}'s file (import it with import_media first)."
        ));
    };
    let number = |value: &Value, key: &str| value.get(key).and_then(Value::as_f64);
    let frame = (
        number(scene, "width").unwrap_or(f64::NAN),
        number(scene, "height").unwrap_or(f64::NAN),
    );
    let layers: &[Value] = scene
        .get("layers")
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice);
    let backed = layers.iter().find(|other| {
        !std::ptr::eq(*other, layer)
            && other.get("type").and_then(Value::as_str) == Some("video")
            && other.get("src") == layer.get("src")
            && number(other, "blur").is_some_and(|blur| blur > 0.0)
            && number(other, "width").is_some_and(|w| w >= frame.0)
            && number(other, "height").is_some_and(|h| h >= frame.1)
    });
    if let Some(backed) = backed {
        return Err(format!(
            "{name} is already framed: {} is its blurred backdrop. Delete the backdrop first to frame it again.",
            layer_name(backed)
        ));
    }
    let duration = number(scene, "duration").unwrap_or(f64::NAN);
    let (from, to) = played_stretch(layer, duration);
    let boxes = layer
        .get("subjectBoxes")
        .filter(|set| set.get("src") == layer.get("src"))
        .and_then(|set| set.get("boxes"))
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let subjects: Vec<Value> = boxes
        .iter()
        .map(|entry| json!({"at": entry.get("at"), "box": entry.get("box")}))
        .collect();
    let mut marked = marked_subject(&Clip::read(&json!({ "subjects": subjects })), from, to);
    let measured = subjects_seen(samples, from, to);
    let part = boxes.iter().any(|entry| {
        let at = number(entry, "at").unwrap_or(f64::NAN);
        entry.get("part").is_some_and(truthy)
            && at >= from - SAMPLE_REACH
            && at <= to + SAMPLE_REACH
    });
    let widened = match (&marked, measured.salient) {
        (Some(mark), Some(salient)) => !part && !mark_holds_salient(mark.bx, salient.bx),
        _ => false,
    };
    if widened && let (Some(mark), Some(salient)) = (marked.as_mut(), measured.salient) {
        let (a, b) = (mark.bx, salient.bx);
        let left = jmin(a[0], b[0]);
        let top = jmin(a[1], b[1]);
        let right = jmax(a[0] + a[2], b[0] + b[2]);
        let bottom = jmax(a[1] + a[3], b[1] + b[3]);
        mark.bx = [left, top, right - left, bottom - top];
        mark.center = [(left + right) / 2.0, (top + bottom) / 2.0];
    }
    let seen = if marked.is_some() {
        Seen::default()
    } else {
        measured
    };
    let screen = layer.get("recording").is_some_and(truthy);
    let clip = Clip::read(&json!({
        "width": size.0, "height": size.1, "name": layer.get("name"),
        "kind": if screen { "screen" } else { "camera" },
    }));
    let layout = shot_layout(
        &clip,
        frame,
        marked.map(|m| m.center).or(seen.face),
        marked.map(|m| m.bx),
        seen.salient,
        None,
        1,
        1.0,
        false,
    );
    let on = if widened {
        json!("mark-salient")
    } else if marked.is_some() {
        json!("mark")
    } else if seen.face.is_some() {
        json!("face")
    } else if seen.salient.is_some() {
        json!("salient")
    } else {
        Value::Null
    };
    let main = rect_of(layout.json.get("main"));
    if layout.kind == "fill" {
        let aim = marked.map(|m| m.bx).or(seen.face_box);
        let past = if burned_marks.is_empty() {
            None
        } else {
            crop_past_marks(main, burned_marks, frame, size, aim, zoom_most)
        };
        let patch = past
            .as_ref()
            .and_then(|p| p.get("box"))
            .filter(|b| b.is_object())
            .cloned()
            .unwrap_or_else(|| main.to_json().to_value());
        let mut answer = json!({"kind": "fill", "on": on, "patch": patch, "backdrop": null});
        if let Some(past) = past {
            answer["marks"] = past["marks"].clone();
        }
        return Ok(answer);
    }
    let mut patch = main.to_json().to_value();
    patch["radius"] = layout.json.get("radius").map_or(Value::Null, J::to_value);
    patch["shadow"] = json!({"color": "#000000B3", "x": 0, "y": whole(0.02 * frame.1), "blur": whole(0.05 * frame.1)});
    let back = layout.json.get("backdrop");
    let back_rect = rect_of(back);
    let back_num = |key: &str| {
        back.and_then(|b| b.get(key))
            .map_or(Value::Null, J::to_value)
    };
    let id = layer
        .get("id")
        .and_then(Value::as_str)
        .unwrap_or("undefined");
    let mut backdrop_id = format!("{id}-blur");
    let mut count = 2;
    while taken.contains(&backdrop_id) {
        backdrop_id = format!("{id}-blur-{count}");
        count += 1;
    }
    let mut backdrop = layer.clone();
    let opacity = back
        .and_then(|b| b.get("opacity"))
        .and_then(|o| match o {
            J::Num(n) => Some(*n),
            _ => None,
        })
        .unwrap_or(f64::NAN);
    let animations: Vec<Value> = layer
        .get("animations")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|animation| backdrop_animation(animation, opacity))
        .collect();
    if let Some(map) = backdrop.as_object_mut() {
        map.insert("id".into(), json!(backdrop_id));
        map.insert("name".into(), json!(format!("{name} blur")));
        map.insert("x".into(), json!(back_rect.x));
        map.insert("y".into(), json!(back_rect.y));
        map.insert("width".into(), json!(back_rect.width));
        map.insert("height".into(), json!(back_rect.height));
        map.insert("blur".into(), back_num("blur"));
        map.insert("opacity".into(), back_num("opacity"));
        map.insert("volume".into(), json!(0));
        map.insert("animations".into(), Value::Array(animations));
        for key in ["radius", "shadow", "subjectBoxes", "move"] {
            map.remove(key);
        }
    }
    Ok(json!({"kind": "blur-fill", "on": on, "patch": patch, "backdrop": backdrop}))
}
