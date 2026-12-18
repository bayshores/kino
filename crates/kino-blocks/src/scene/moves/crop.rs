//! Where a clip's subject is, and the crop that keeps it in a box.
use super::kit::{Point, point};
use crate::formats::RectBox;
use crate::scene::style::Frame;
use crate::scene::values::{Fields, Object, whole};
use serde_json::Value;

/// A face counts from this share of the picture: a person, not a poster in the back.
const FACE_AREA: f64 = 0.004;
/// Seconds a measured sample, or a mark, stands in for the moment beside it.
const REACH: f64 = 0.5;

/// How a subject was found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Found {
    /// Someone marked it.
    Mark,
    Face,
    /// Only where the eye goes: a wide guess, not a subject.
    Salient,
}

impl Found {
    pub fn phrase(self) -> &'static str {
        match self {
            Self::Mark => "marked subject",
            Self::Face => "face",
            Self::Salient => "salient area",
        }
    }
}

/// A clip's subject, in fractions of its picture.
#[derive(Debug, Clone, Copy)]
pub struct Sighting {
    pub center: Point,
    pub area: RectBox,
    pub found: Found,
}

/// A number field of a layer, or `usual` when it is missing.
pub fn number_or(layer: &Object, key: &str, usual: f64) -> f64 {
    layer.get(key).and_then(Value::as_f64).unwrap_or(usual)
}

/// The second of its file a clip shows at scene time `time`.
pub fn file_second(layer: &Object, time: f64) -> f64 {
    let played = (time - layer.number("mediaStart")) * number_or(layer, "mediaSpeed", 1.0);
    layer.number("mediaOffset") + played
}

/// Whether a clip plays at `time`; a picture always shows.
pub fn plays(layer: &Object, time: f64) -> bool {
    if layer.string("type") != "video" {
        return true;
    }
    let (begins, length) = (layer.number("mediaStart"), layer.number("mediaDuration"));
    time >= begins - 1e-6 && (length <= 0.0 || time < begins + length)
}

/// The smallest box around all of these.
pub fn around(boxes: &[[f64; 4]]) -> Option<RectBox> {
    let least = |of: fn(&[f64; 4]) -> f64| boxes.iter().map(of).min_by(f64::total_cmp);
    let most = |of: fn(&[f64; 4]) -> f64| boxes.iter().map(of).max_by(f64::total_cmp);
    let (left, top) = (least(|area| area[0])?, least(|area| area[1])?);
    let right = most(|area| area[0] + area[2])?;
    let bottom = most(|area| area[1] + area[3])?;
    Some(RectBox::new(left, top, right - left, bottom - top))
}

fn four(value: &Value) -> Option<[f64; 4]> {
    let sides: Vec<f64> = value.as_array()?.iter().filter_map(Value::as_f64).collect();
    sides.try_into().ok()
}

/// Where a clip's subject is in the stretch `from` to `to` of its file: the box someone marked,
/// else the faces measured there, else where the eye goes.
pub fn subject_in(layer: &Object, samples: &[Value], from: f64, to: f64) -> Option<Sighting> {
    marked(layer, from, to).or_else(|| measured(samples, from, to))
}

fn marked(layer: &Object, from: f64, to: f64) -> Option<Sighting> {
    let marks = layer.get("subjectBoxes")?;
    if marks["src"].as_str() != Some(layer.string("src")) {
        return None;
    }
    let near = |mark: &&Value| {
        let at = mark["at"].as_f64();
        at.is_some_and(|at| at >= from - REACH && at <= to + REACH)
    };
    let boxes: Vec<[f64; 4]> = marks["boxes"]
        .as_array()?
        .iter()
        .filter(near)
        .filter_map(|mark| four(&mark["box"]))
        .collect();
    let all = around(&boxes)?;
    // Marks are in percent, with each side rounded on its own.
    let (left, top) = (all.x / 100.0, all.y / 100.0);
    let (right, bottom) = ((all.x + all.width) / 100.0, (all.y + all.height) / 100.0);
    Some(Sighting {
        center: point((left + right) / 2.0, (top + bottom) / 2.0),
        area: RectBox::new(left, top, right - left, bottom - top),
        found: Found::Mark,
    })
}

/// A sample's boxes, and whether each is a face (else it is where the eye goes).
pub(super) fn boxes_of(sample: &Value) -> Vec<([f64; 4], bool)> {
    let list = sample["subjects"].as_array().or(sample["faces"].as_array());
    let read = |entry: &Value| match entry.is_array() {
        true => Some((four(entry)?, true)),
        false => Some((four(&entry["box"])?, entry["kind"] != "saliency")),
    };
    list.into_iter().flatten().filter_map(read).collect()
}

/// The samples in a stretch, or the closest one when none falls inside it.
pub(super) fn samples_near(samples: &[Value], from: f64, to: f64) -> Vec<&Value> {
    let time = |sample: &Value| sample["t"].as_f64();
    let usable: Vec<(&Value, f64)> = samples
        .iter()
        .filter(|sample| sample["subjects"].is_array() || sample["faces"].is_array())
        .filter_map(|sample| Some((sample, time(sample)?)))
        .collect();
    let inside: Vec<&Value> = usable
        .iter()
        .filter(|(_, at)| *at >= from - 1e-6 && *at <= to + 1e-6)
        .map(|(sample, _)| *sample)
        .collect();
    if !inside.is_empty() {
        return inside;
    }
    let middle = (from + to) / 2.0;
    let away = |at: f64| (at - middle).abs();
    usable
        .iter()
        .min_by(|a, b| away(a.1).total_cmp(&away(b.1)))
        .filter(|(_, at)| away(*at) <= REACH + (to - from) / 2.0)
        .map(|(sample, _)| vec![*sample])
        .unwrap_or_default()
}

fn measured(samples: &[Value], from: f64, to: f64) -> Option<Sighting> {
    let near = samples_near(samples, from, to);
    let boxes: Vec<([f64; 4], bool)> = near.into_iter().flat_map(boxes_of).collect();
    let faces: Vec<[f64; 4]> = boxes
        .iter()
        .filter(|(area, face)| *face && area[2] * area[3] >= FACE_AREA)
        .map(|(area, _)| *area)
        .collect();
    if let Some(area) = around(&faces) {
        // The biggest face counts most.
        let (mut x, mut y, mut weight) = (0.0, 0.0, 0.0);
        for [left, top, width, height] in faces {
            let size = width * height;
            x += (left + width / 2.0) * size;
            y += (top + height / 2.0) * size;
            weight += size;
        }
        return Some(Sighting {
            center: point(x / weight, y / weight),
            area,
            found: Found::Face,
        });
    }
    let eye: Vec<[f64; 4]> = boxes
        .iter()
        .filter(|(_, face)| !face)
        .map(|(area, _)| *area)
        .collect();
    let area = around(&eye)?;
    Some(Sighting {
        center: point(area.x + area.width / 2.0, area.y + area.height / 2.0),
        area,
        found: Found::Salient,
    })
}

/// A box for a picture of size `source` that covers `frame`, with `focus` (fractions of the
/// picture) a little above the frame's middle as far as covering allows.
pub fn cover_box(source: Frame, frame: Frame, focus: Option<Point>, zoom: f64) -> RectBox {
    let scale = (frame.width / source.width).max(frame.height / source.height) * zoom;
    let (width, height) = (source.width * scale, source.height * scale);
    let (aim, target) = match focus {
        Some(focus) => (focus, point(0.5, 0.42)),
        None => (point(0.5, 0.5), point(0.5, 0.5)),
    };
    let x = (frame.width * target.x - aim.x * width).max(frame.width - width);
    let y = (frame.height * target.y - aim.y * height).max(frame.height - height);
    RectBox::new(
        whole(x.min(0.0)),
        whole(y.min(0.0)),
        whole(width),
        whole(height),
    )
}
