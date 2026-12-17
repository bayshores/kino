//! Where a part of a face sits in a footage frame (`engine/footage/faceParts.js`), for place
//! {layers, on, of}: a box the agent marked for that part (exact), a head mark, or the largest face
//! kino measured, and the point on it for a mouth, the eyes, between the eyes, the face or above the
//! head. Boxes are `[x, y, w, h]` in % of the source frame; samples' boxes are fractions.

use serde_json::{Value, json};

use super::layout::box_entry;
use super::order;

/// `FACE_PARTS`, in the original's order.
pub const FACE_PARTS: [&str; 5] = ["mouth", "eyes", "between-eyes", "face", "above-head"];
/// `FACE_REACH`: a mark or a measured face counts this many file seconds away.
pub const FACE_REACH: f64 = 0.5;
/// `FACE_AREA`: a face counts when it is at least this share of the frame.
const FACE_AREA: f64 = 0.004;
/// `HEAD_SHAPE`: a mark without a part is the head when no taller than this many times its width.
const HEAD_SHAPE: f64 = 1.6;

/// `PART_SHARES[kind][part]`: each part's center as shares of a face box (`head` or `detected`).
pub fn part_share(kind: &str, part: &str) -> Option<[f64; 2]> {
    let shares: &[(&str, [f64; 2])] = match kind {
        "head" => &[
            ("mouth", [0.5, 0.82]),
            ("eyes", [0.5, 0.43]),
            ("between-eyes", [0.5, 0.43]),
            ("face", [0.5, 0.62]),
        ],
        "detected" => &[
            ("mouth", [0.5, 0.78]),
            ("eyes", [0.5, 0.38]),
            ("between-eyes", [0.5, 0.38]),
            ("face", [0.5, 0.55]),
        ],
        _ => return None,
    };
    shares
        .iter()
        .find(|(name, _)| *name == part)
        .map(|(_, share)| *share)
}

/// `partOf(entry)`: the part a mark names, trimmed and lowercase ("" for none).
pub fn part_of(entry: &Value) -> String {
    match entry.get("part") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.trim().to_lowercase(),
        Some(other) => other.to_string().trim().to_lowercase(),
    }
}

fn num(value: Option<&Value>) -> f64 {
    value.and_then(Value::as_f64).unwrap_or(f64::NAN)
}

/// `pickFace({marks, samples, sourceTime, on, size, reach})`: `{box, how, at}` with how "part",
/// "head" or "detected", or None when no face is near `source_time`.
pub fn pick_face(
    marks: &Value,
    samples: &Value,
    source_time: f64,
    on: &str,
    size: Option<(f64, f64)>,
    reach: f64,
) -> Option<Value> {
    let mut near: Vec<&Value> = marks
        .as_array()
        .into_iter()
        .flatten()
        .filter(|entry| {
            entry.get("box").is_some_and(Value::is_array)
                && (num(entry.get("at")) - source_time).abs() <= reach + 1e-9
        })
        .collect();
    let gap = |entry: &Value, key: &str| (num(entry.get(key)) - source_time).abs();
    near.sort_by(|a, b| order(gap(a, "at") - gap(b, "at")));
    let found = |entry: &Value, how: &str| json!({"box": entry["box"].clone(), "how": how, "at": entry.get("at").cloned().unwrap_or(Value::Null)});
    let exact = near.iter().find(|entry| {
        let part = part_of(entry);
        part == on || (on == "between-eyes" && part == "eyes")
    });
    if let Some(exact) = exact
        && on != "above-head"
        && on != "face"
    {
        return Some(found(exact, "part"));
    }
    let aspect = match size {
        Some((width, height)) if width > 0.0 && height > 0.0 => height / width,
        _ => 1.0,
    };
    let head = near.iter().find(|entry| {
        let part = part_of(entry);
        if part == "face" || part == "head" {
            return true;
        }
        let bx = &entry["box"];
        part.is_empty() && (num(bx.get(3)) * aspect) / num(bx.get(2)) <= HEAD_SHAPE
    });
    if let Some(head) = head {
        return Some(found(head, "head"));
    }
    let mut measured: Vec<&Value> = samples
        .as_array()
        .into_iter()
        .flatten()
        .filter(|sample| {
            sample
                .get("t")
                .and_then(Value::as_f64)
                .is_some_and(|t| t.is_finite() && (t - source_time).abs() <= reach + 1e-9)
        })
        .collect();
    measured.sort_by(|a, b| order(gap(a, "t") - gap(b, "t")));
    for sample in measured {
        let list = match sample.get("subjects").filter(|s| s.is_array()) {
            Some(subjects) => subjects,
            None => sample.get("faces").unwrap_or(&Value::Null),
        };
        let faces: Vec<[f64; 4]> = list
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(box_entry)
            .filter(|(bx, face)| *face && bx[2] * bx[3] >= FACE_AREA)
            .map(|(bx, _)| bx)
            .collect();
        let Some(first) = faces.first().copied() else {
            continue;
        };
        let biggest = faces.iter().skip(1).fold(first, |best, bx| {
            if bx[2] * bx[3] > best[2] * best[3] {
                *bx
            } else {
                best
            }
        });
        return Some(
            json!({"box": biggest.map(|value| value * 100.0), "how": "detected", "at": sample["t"].clone()}),
        );
    }
    None
}

/// `facePartPoint(found, on, {offset, shares})`: `{point: [x, y], edge}` in % of the source frame;
/// edge "bottom" for above-head (the placed layers' bottom on the point), else "center". `shares`
/// (`{part: [x, y]}`) replaces the part shares for the found kind of box. None where the original
/// throws (a part with no share).
pub fn face_part_point(
    found: &Value,
    on: &str,
    offset: Option<[f64; 2]>,
    shares: Option<&Value>,
) -> Option<Value> {
    let bx = &found["box"];
    let [x, y, w, h] = [0, 1, 2, 3].map(|i| num(bx.get(i)));
    let [dx, dy] = offset.unwrap_or([0.0, 0.0]);
    if on == "above-head" {
        return Some(
            json!({"point": [x + w * (0.5 + dx / 100.0), y + h * (dy / 100.0)], "edge": "bottom"}),
        );
    }
    let how = found.get("how").and_then(Value::as_str).unwrap_or("");
    let [sx, sy] = if how == "part" {
        [0.5, 0.5]
    } else {
        match shares {
            Some(shares) => {
                let share = shares.get(on)?;
                [num(share.get(0)), num(share.get(1))]
            }
            None => part_share(how, on)?,
        }
    };
    Some(json!({"point": [x + w * (sx + dx / 100.0), y + h * (sy + dy / 100.0)], "edge": "center"}))
}
