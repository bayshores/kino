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
fn box_entry(entry: &Value) -> Option<([f64; 4], bool)> {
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
        return (Some([x / weight, y / weight]), None);
    }
    let eye: Vec<[f64; 4]> = entries
        .iter()
        .filter(|(_, face)| !*face)
        .map(|(b, _)| *b)
        .collect();
    if eye.is_empty() {
        return (None, None);
    }
    let left = min_of(eye.iter().map(|b| b[0]));
    let top = min_of(eye.iter().map(|b| b[1]));
    let right = max_of(eye.iter().map(|b| b[0] + b[2]));
    let bottom = max_of(eye.iter().map(|b| b[1] + b[3]));
    (
        None,
        Some(Salient {
            bx: [left, top, right - left, bottom - top],
            center: [(left + right) / 2.0, (top + bottom) / 2.0],
        }),
    )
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
