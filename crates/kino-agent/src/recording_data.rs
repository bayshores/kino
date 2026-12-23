//! What kino keeps of a screen recording: its pointer path, clicks, keys, marks and carets, thinned
//! to a few numbers each, and its sound as one track. `recorder.rs` runs the recording itself.

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::AgentService;

const RECORDING_VERSION: u32 = 1;
const MAX_MOVES: usize = 6000;
const MAX_ITEMS: usize = 2000;
const THIN_TOLERANCE: f64 = 0.75;
const DRAG_DISTANCE: f64 = 4.0;

pub(crate) fn read_events(folder: &Path) -> Vec<Value> {
    std::fs::read_to_string(folder.join("events.jsonl"))
        .unwrap_or_default()
        .lines()
        .filter_map(|line| serde_json::from_str(line.trim()).ok())
        .collect()
}

/// The helper writes the computer's sound and the microphone as two tracks; kino plays a clip's
/// first track only, so both are mixed into one (the picture is copied as it is).
pub(crate) fn one_sound_track(file: &Path) -> PathBuf {
    let tools = kino_render_gpu::FfmpegPipeConfig::default();
    let probe = std::process::Command::new(&tools.ffprobe_path)
        .args([
            "-v",
            "error",
            "-select_streams",
            "a",
            "-show_entries",
            "stream=index",
            "-of",
            "csv=p=0",
        ])
        .arg(file)
        .output();
    let count = probe
        .map(|o| {
            String::from_utf8_lossy(&o.stdout)
                .lines()
                .filter(|l| !l.trim().is_empty())
                .count()
        })
        .unwrap_or(0);
    if count < 2 {
        return file.to_path_buf();
    }
    let mixed = file.with_file_name("screen-mixed.mp4");
    let inputs: String = (0..count).map(|i| format!("[0:a:{i}]")).collect();
    let made = std::process::Command::new(&tools.ffmpeg_path)
        .args(["-v", "error", "-y", "-i"])
        .arg(file)
        .args([
            "-filter_complex",
            &format!("{inputs}amix=inputs={count}:duration=longest:normalize=0[a]"),
            "-map",
            "0:v:0",
            "-map",
            "[a]",
            "-c:v",
            "copy",
            "-c:a",
            "aac",
            "-b:a",
            "192k",
            "-movflags",
            "+faststart",
        ])
        .arg(&mixed)
        .status();
    if made.is_ok_and(|s| s.success()) {
        mixed
    } else {
        file.to_path_buf()
    }
}

// ---- compacting ---------------------------------------

fn round_to(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}
fn time(value: f64) -> f64 {
    round_to(value, 2)
}
fn point(value: f64) -> f64 {
    round_to(value, 1)
}

/// The kind of a typed character: kino keeps kinds, never the text.
fn key_kind(key: Option<&str>) -> String {
    let Some(key) = key.filter(|k| !k.is_empty()) else {
        return "other".into();
    };
    let mut chars = key.chars();
    let (Some(c), None) = (chars.next(), chars.next()) else {
        return key.to_string();
    };
    if c.is_alphabetic() {
        "letter"
    } else if c.is_numeric() {
        "digit"
    } else if c == ' ' {
        "space"
    } else if !c.is_control() && !c.is_whitespace() {
        "punctuation"
    } else {
        "other"
    }
    .into()
}

fn off_line(a: &[f64; 4], b: &[f64; 4], p: &[f64; 4]) -> f64 {
    let span = b[0] - a[0];
    let share = if span > 0.0 {
        (p[0] - a[0]) / span
    } else {
        0.0
    };
    (a[1] + (b[1] - a[1]) * share - p[1]).hypot(a[2] + (b[2] - a[2]) * share - p[2])
}

/// Drops samples the straight line between their kept neighbors passes within `tolerance` of;
/// samples whose cursor shape differs are kept.
fn thin_path(samples: &[[f64; 4]], tolerance: f64) -> Vec<[f64; 4]> {
    if samples.len() < 3 {
        return samples.to_vec();
    }
    let mut kept = vec![samples[0]];
    let mut anchor = 0;
    let mut end = 2;
    while end < samples.len() {
        let mut fits = samples[end][3] == samples[anchor][3];
        let mut index = anchor + 1;
        while fits && index < end {
            fits = samples[index][3] == samples[anchor][3]
                && off_line(&samples[anchor], &samples[end], &samples[index]) <= tolerance;
            index += 1;
        }
        if fits && end - anchor < 240 {
            end += 1;
            continue;
        }
        anchor = end - 1;
        kept.push(samples[anchor]);
        end = anchor + 2;
    }
    kept.push(samples[samples.len() - 1]);
    kept
}

fn evenly<T: Clone>(items: Vec<T>, most: usize) -> Vec<T> {
    if items.len() <= most {
        return items;
    }
    (0..most)
        .map(|i| {
            items[((i * (items.len() - 1)) as f64 / (most - 1) as f64).round() as usize].clone()
        })
        .collect()
}

/// The compact copy of a recording a video layer keeps: `meta` is recording.json, `events` the
/// parsed lines of events.jsonl.
pub fn compact_recording(meta: &Value, events: &[Value]) -> Value {
    let num = |v: &Value| v.as_f64().filter(|n| n.is_finite());
    let frame = [
        point(num(&meta["frame"]["width"]).unwrap_or(0.0)),
        point(num(&meta["frame"]["height"]).unwrap_or(0.0)),
    ];
    let duration = round_to(num(&meta["duration"]).unwrap_or(0.0).max(0.0), 3);
    let late = duration + 0.5;
    let mut sorted: Vec<&Value> = events
        .iter()
        .filter(|e| num(&e["t"]).is_some_and(|t| (0.0..=late).contains(&t)))
        .collect();
    sorted.sort_by(|a, b| {
        num(&a["t"])
            .unwrap_or(0.0)
            .partial_cmp(&num(&b["t"]).unwrap_or(0.0))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let mut shapes: Vec<String> = Vec::new();
    let mut shape_index = |cursor: Option<&Value>| -> f64 {
        let name = cursor
            .and_then(|c| match c {
                Value::String(s) => meta["cursors"].get(s),
                Value::Number(n) => n.as_u64().and_then(|i| meta["cursors"].get(i as usize)),
                _ => None,
            })
            .and_then(|c| c["shape"].as_str())
            .unwrap_or("arrow")
            .to_string();
        match shapes.iter().position(|s| *s == name) {
            Some(i) => i as f64,
            None => {
                shapes.push(name);
                (shapes.len() - 1) as f64
            }
        }
    };
    let button_of = |e: &Value| match e["button"].as_str() {
        Some(b @ ("left" | "right" | "other")) => b.to_string(),
        _ => "left".to_string(),
    };
    let mut raw: Vec<[f64; 4]> = Vec::new();
    let (mut clicks, mut drags, mut keys, mut marks, mut carets, mut scrolls) = (
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
        Vec::new(),
    );
    // button -> [at, x, y, farthest]
    let mut pressed: Vec<(String, [f64; 4])> = Vec::new();
    let mut shape: Option<f64> = None;
    let mut last: Option<[f64; 4]> = None;
    for event in sorted {
        let at = num(&event["t"]).unwrap_or(0.0);
        let kind = event["type"].as_str().unwrap_or("");
        let xy = num(&event["x"]).zip(num(&event["y"]));
        match (kind, xy) {
            ("move", Some((x, y))) => {
                if event.get("cursor").is_some() {
                    shape = Some(shape_index(event.get("cursor")));
                }
                let s = *shape.get_or_insert_with(|| shape_index(None));
                // A long gap means the pointer stood still until just before this move.
                if let Some(prev) = last
                    && at - prev[0] > 0.05
                {
                    raw.push([at - 1.0 / 60.0, prev[1], prev[2], prev[3]]);
                }
                let sample = [at, x, y, s];
                last = Some(sample);
                raw.push(sample);
                for (_, press) in &mut pressed {
                    press[3] = press[3].max((x - press[1]).hypot(y - press[2]));
                }
            }
            ("down", Some((x, y))) => {
                let button = button_of(event);
                let source = event["source"]
                    .as_str()
                    .filter(|s| ["agent", "person"].contains(s))
                    .unwrap_or("unknown");
                clicks.push(json!([time(at), point(x), point(y), button, source]));
                pressed.retain(|(b, _)| *b != button);
                pressed.push((button, [at, x, y, 0.0]));
            }
            ("up", _) => {
                let button = button_of(event);
                if let Some(index) = pressed.iter().position(|(b, _)| *b == button) {
                    let (_, press) = pressed.remove(index);
                    let (ux, uy) = xy.unwrap_or((press[1], press[2]));
                    if press[3] > DRAG_DISTANCE
                        || (ux - press[1]).hypot(uy - press[2]) > DRAG_DISTANCE
                    {
                        drags.push(json!([time(press[0]), time(at)]));
                    }
                }
            }
            ("key", _) => {
                let shortcut = event["shortcut"].as_bool() == Some(true);
                let kind = if shortcut {
                    let mut parts: Vec<String> = event["mods"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .filter_map(|m| m.as_str().map(str::to_string))
                        .collect();
                    parts.push(event["key"].as_str().unwrap_or("other").to_string());
                    parts.join("+")
                } else {
                    key_kind(event["key"].as_str())
                };
                let kind: String = kind.chars().take(32).collect();
                keys.push(json!([time(at), kind, u8::from(shortcut)]));
            }
            ("mark", _) => {
                if let Some(label) = event["label"].as_str() {
                    marks.push(json!([
                        time(at),
                        label.chars().take(120).collect::<String>()
                    ]));
                }
            }
            ("caret", Some((x, y))) => {
                if let (Some(w), Some(h)) = (num(&event["width"]), num(&event["height"])) {
                    carets.push(json!([time(at), point(x), point(y), point(w), point(h)]));
                }
            }
            ("scroll", Some((x, y))) => scrolls.push(json!([time(at), point(x), point(y)])),
            _ => {}
        }
    }
    let mut tolerance = THIN_TOLERANCE;
    let mut moves = thin_path(&raw, tolerance);
    while moves.len() > MAX_MOVES && tolerance < 64.0 {
        tolerance *= 2.0;
        moves = thin_path(&raw, tolerance);
    }
    let moves: Vec<[f64; 4]> = evenly(moves, MAX_MOVES)
        .into_iter()
        .map(|[t, x, y, s]| [time(t), point(x), point(y), s])
        .collect();
    // Rounding can put two samples on one time; the later wins.
    let moves: Vec<Value> = moves
        .iter()
        .enumerate()
        .filter(|(i, m)| *i + 1 == moves.len() || moves[i + 1][0] > m[0])
        .map(|(_, m)| json!([m[0], m[1], m[2], m[3] as u64]))
        .collect();
    let scale = num(&meta["scale"]).filter(|s| *s > 0.0).unwrap_or(1.0);
    json!({
        "version": RECORDING_VERSION, "frame": frame, "scale": scale, "duration": duration,
        "moves": moves, "shapes": if shapes.is_empty() { vec!["arrow".to_string()] } else { shapes },
        "clicks": evenly(clicks, MAX_ITEMS), "drags": evenly(drags, MAX_ITEMS),
        "keys": evenly(keys, MAX_ITEMS), "marks": evenly(marks, MAX_ITEMS),
        "carets": evenly(carets, MAX_ITEMS), "scrolls": evenly(scrolls, MAX_ITEMS),
    })
}

/// The compact recording kept next to a library video, when it has one.
pub fn recording_for(svc: &AgentService, media_id: &str) -> Option<Value> {
    let text =
        std::fs::read_to_string(svc.media().sidecar_path(media_id, ".recording.json")).ok()?;
    let value: Value = serde_json::from_str(&text).ok()?;
    kino_schema::recording::validate_recording_value(&value, "recording")
        .ok()
        .map(|()| value)
}
