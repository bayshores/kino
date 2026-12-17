//! `mark_subject` (`backend/agent/blocks-ops.mjs applyMarkSubject`): the agent's box around the
//! subject on a video's source frame, kept on the layer (`subjectBoxes`) for crops and framing;
//! `shows` marks what of the person's ask the frame shows (`askShows`), apart from the subject.

use kino_anim::playback::{media_frame_state, media_playback_range};
use kino_schema::Document;
use serde_json::{Value, json};

use crate::reach_ops::Reached;

/// The most boxes, part characters and shows marks a layer keeps (`engine/sourceView.js`).
const MAX_SUBJECT_BOXES: usize = 600;
const MAX_PART: usize = 80;
const MAX_ASK_SHOWS: usize = 200;
/// A box belongs to the source frame within this many seconds of its `at`.
const SAME_MOMENT: f64 = 0.02;
const EDGE_SLACK: f64 = 0.05;

pub fn help() -> &'static str {
    "mark_subject {layer, t, box?, part?, shows?}: box [x, y, w, h] in % of the video's source frame (look {mode:\"source\"} draws the grid) around the subject at scene second t; crops and framing follow it. part names what the box is (\"face\", \"eyes\"); box:null removes the box at t. shows:\"<word>\" marks what of the person's ask the frame shows (alone it changes no box; with box:null it removes that mark)."
}

fn round(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}

fn shown(seconds: f64) -> f64 {
    round(seconds, 2)
}

/// A box as kept: four numbers in % of the frame, rounded to 0.1, pulled back to the frame's edge.
fn subject_box(value: &Value) -> Option<[f64; 4]> {
    let items = value.as_array()?;
    if items.len() != 4 {
        return None;
    }
    let mut numbers = [0.0; 4];
    for (slot, item) in numbers.iter_mut().zip(items) {
        *slot = round(item.as_f64().filter(|n| n.is_finite())?, 1);
    }
    let [x, y, mut w, mut h] = numbers;
    if x < 0.0
        || y < 0.0
        || w <= 0.0
        || h <= 0.0
        || x + w > 100.0 + EDGE_SLACK
        || y + h > 100.0 + EDGE_SLACK
    {
        return None;
    }
    w = w.min(round(100.0 - x, 1));
    h = h.min(round(100.0 - y, 1));
    (w > 0.0 && h > 0.0).then_some([x, y, w, h])
}

/// The entries of a kept list (`subjectBoxes.boxes` or `askShows.marks`) marked on the file the
/// layer plays now; ones marked on an earlier file are dropped.
fn kept(field: Option<&Value>, src: &str, list: &str) -> Vec<Value> {
    match field {
        Some(value) if value.get("src").and_then(Value::as_str) == Some(src) => value
            .get(list)
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default(),
        _ => Vec::new(),
    }
}

fn at_of(entry: &Value) -> f64 {
    entry.get("at").and_then(Value::as_f64).unwrap_or(0.0)
}

fn sorted(mut entries: Vec<Value>) -> Vec<Value> {
    entries.sort_by(|a, b| at_of(a).total_cmp(&at_of(b)));
    entries
}

fn count(number: usize) -> String {
    format!(
        "{number} {} on this layer",
        if number == 1 { "box" } else { "boxes" }
    )
}

pub fn apply(doc: &Document, op: &Value) -> Result<Reached, String> {
    let layer_id = op
        .get("layerId")
        .and_then(Value::as_str)
        .ok_or("mark_subject needs layer, a video layer's name or code.")?;
    let mut next = doc.clone();
    let scene = next
        .scenes
        .iter_mut()
        .find(|s| s.layers.iter().any(|l| l.id == layer_id))
        .ok_or_else(|| format!("No layer \"{layer_id}\"."))?;
    let duration = scene.duration;
    let layer = scene
        .layers
        .iter_mut()
        .find(|l| l.id == layer_id)
        .ok_or("No layer.")?;
    let name = if layer.name.is_empty() {
        layer.id.clone()
    } else {
        layer.name.clone()
    };
    let kind = layer.layer_type.as_str();
    if kind != "video" {
        let article = if kind.starts_with(['a', 'e', 'i', 'o', 'u']) {
            "an"
        } else {
            "a"
        };
        return Err(format!(
            "mark_subject needs a video layer; {name} is {article} {kind} layer."
        ));
    }
    let t = op
        .get("t")
        .and_then(Value::as_f64)
        .filter(|t| t.is_finite() && *t >= 0.0 && *t <= duration);
    let Some(t) = t else {
        // The refusal names the layer's own span in scene seconds, so the next call can be sent as it is.
        let range = media_playback_range(layer, duration);
        let (from, to) = (
            round(range.as_ref().map_or(0.0, |r| r.start), 3),
            round(range.as_ref().map_or(duration, |r| r.end), 3),
        );
        let middle = round((from + to) / 2.0, 3);
        let said = if op.get("t").is_none() {
            format!("No t and no look at {name} yet: t is scene seconds")
        } else {
            "t is scene seconds".to_string()
        };
        return Err(format!(
            "{said}, from 0 to {}. {name} shows from {from} to {to} s (look {{mode:\"source\", layer:\"{name}\", t:{middle}}} first, then mark_subject {{layer:\"{name}\", t:{middle}, box}}).",
            round(duration, 3)
        ));
    };
    let at = round(media_frame_state(layer, t).source_time, 3);
    let src = layer.src.clone();
    let boxes = kept(layer.extra.get("subjectBoxes"), &src, "boxes");
    let others: Vec<Value> = boxes
        .iter()
        .filter(|e| (at_of(e) - at).abs() > SAME_MOMENT + 1e-9)
        .cloned()
        .collect();
    let shows = match op.get("shows") {
        None | Some(Value::Null) => None,
        Some(Value::String(words)) => Some(words.trim().to_string()),
        Some(_) => Some(String::new()),
    };
    if let Some(words) = &shows
        && !(1..=30).contains(&words.chars().count())
    {
        return Err("shows is 1-30 characters naming what of their ask this frame shows (the word ask_unmet names), such as shows:\"tower\".".into());
    }
    let marks = kept(layer.extra.get("askShows"), &src, "marks");
    let mark_others: Vec<Value> = marks
        .iter()
        .filter(|e| (at_of(e) - at).abs() > SAME_MOMENT + 1e-9)
        .cloned()
        .collect();
    let set_marks = |layer: &mut kino_schema::Layer, list: Vec<Value>| {
        if list.is_empty() {
            layer.extra.remove("askShows");
        } else {
            layer.extra.insert(
                "askShows".into(),
                json!({ "src": src, "marks": sorted(list) }),
            );
        }
    };
    let box_value = op.get("box");
    let note;
    if let Some(words) = &shows
        && matches!(box_value, Some(Value::Null) | None)
    {
        if box_value.is_some() {
            if mark_others.len() == marks.len() {
                return Err(format!(
                    "There is no shows mark at file {} s to remove.",
                    shown(at)
                ));
            }
            set_marks(layer, mark_others);
            note = format!(
                "mark_subject {name}: removed the shows mark at file {} s",
                shown(at)
            );
        } else {
            if mark_others.len() >= MAX_ASK_SHOWS {
                return Err(format!(
                    "{name} has {MAX_ASK_SHOWS} shows marks, the most kept."
                ));
            }
            let mut list = mark_others;
            list.push(json!({ "at": at, "what": words }));
            set_marks(layer, list);
            note = format!(
                "mark_subject {name}: shows \"{words}\" at file {} s (the subject boxes are unchanged)",
                shown(at)
            );
        }
        return Ok(Reached {
            document: next,
            notes: vec![note],
        });
    }
    match box_value {
        Some(Value::Null) => {
            if others.len() == boxes.len() {
                let times: Vec<String> =
                    boxes.iter().map(|e| shown(at_of(e)).to_string()).collect();
                let listed = match times.len() {
                    0 => "no boxes on this layer".to_string(),
                    n if n > 8 => format!("boxes at {}, … s", times[..8].join(", ")),
                    _ => format!("boxes at {} s", times.join(", ")),
                };
                return Err(format!(
                    "There is no box at file {} s to remove ({listed}).",
                    shown(at)
                ));
            }
            let left = others.len();
            if others.is_empty() {
                layer.extra.remove("subjectBoxes");
            } else {
                layer.extra.insert(
                    "subjectBoxes".into(),
                    json!({ "src": src, "boxes": others }),
                );
            }
            note = format!(
                "mark_subject {name}: removed the box at file {} s · {}",
                shown(at),
                count(left)
            );
        }
        _ => {
            // Four numbers from 0 to 1 are a fraction box (many vision tools give those).
            if let Some(items) = box_value.and_then(Value::as_array)
                && items.len() == 4
                && items
                    .iter()
                    .all(|v| v.as_f64().is_some_and(|n| (0.0..=1.0).contains(&n)))
            {
                let percent: Vec<String> = items
                    .iter()
                    .map(|v| round(v.as_f64().unwrap_or(0.0) * 100.0, 3).to_string())
                    .collect();
                let given: Vec<String> = items.iter().map(Value::to_string).collect();
                return Err(format!(
                    "box is in % of the source frame (0-100), not 0-1: [{}], not [{}].",
                    percent.join(", "),
                    given.join(", ")
                ));
            }
            let Some(rect) = box_value.and_then(subject_box) else {
                return Err("box is [x, y, w, h] in % of the source frame (look {mode:\"source\"} draws the grid), such as [40, 10, 25, 80]: each from 0 to 100, w and h above 0, x + w and y + h at most 100.".into());
            };
            if others.len() >= MAX_SUBJECT_BOXES {
                return Err(format!(
                    "{name} has {MAX_SUBJECT_BOXES} subject boxes, the most kept; remove some with box:null."
                ));
            }
            let part = match op.get("part") {
                None | Some(Value::Null) => None,
                Some(Value::String(words)) => Some(words.trim().to_string()),
                Some(_) => Some(String::new()),
            };
            if let Some(words) = &part {
                let length = words.chars().count();
                if !(1..=MAX_PART).contains(&length) {
                    return Err(format!(
                        "part is 1-{MAX_PART} characters naming the part you mean (eyes), or leave it out for the whole subject; yours is {length}."
                    ));
                }
            }
            if shows.is_some() && mark_others.len() >= MAX_ASK_SHOWS {
                return Err(format!(
                    "{name} has {MAX_ASK_SHOWS} shows marks, the most kept."
                ));
            }
            let mut entry = json!({ "at": at, "box": rect, "by": "agent" });
            if let Some(words) = &part {
                entry["part"] = json!(words);
            }
            let mut list = others;
            list.push(entry);
            let total = list.len();
            layer.extra.insert(
                "subjectBoxes".into(),
                json!({ "src": src, "boxes": sorted(list) }),
            );
            if let Some(words) = &shows {
                let mut list = mark_others;
                list.push(json!({ "at": at, "what": words }));
                set_marks(layer, list);
            }
            let rect_words: Vec<String> = rect.iter().map(f64::to_string).collect();
            note = format!(
                "mark_subject {name}: agent box [{}]{}{} at file {} s · {}",
                rect_words.join(", "),
                part.map(|p| format!(" ({p})")).unwrap_or_default(),
                shows
                    .map(|s| format!(" and shows \"{s}\""))
                    .unwrap_or_default(),
                shown(at),
                count(total)
            );
        }
    }
    Ok(Reached {
        document: next,
        notes: vec![note],
    })
}
