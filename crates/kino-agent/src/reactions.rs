//! Passive viewer reaction telemetry collector (`agent-reactions`).
//!
//! Stores bounded per-project viewing signals (`played`, `again`, `skip`, `pause`,
//! `through`, `good`, `bad`) in `AgentState.extra["reactions"]` with zero PII and zero
//! network traffic. Reactions are evidence rather than instructions and are never shared
//! across projects.

use std::collections::{BTreeMap, HashSet};

use chrono::Utc;
use kino_anim::visible_by_operations;
use kino_schema::{Document, LayerType, Scene};
use kino_store::AgentState;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};

/// Supported passive viewing and bookmark reaction kinds.
pub const REACTION_KINDS: [&str; 7] = [
    "played", "again", "skip", "pause", "through", "good", "bad",
];

/// Maximum reaction entries kept per project in the ring buffer.
pub const MAX_REACTIONS: usize = 300;
/// Maximum explicit `good`/`bad` marks kept among the entries.
pub const MAX_MARKS: usize = 60;
/// Maximum entries accepted in a single batch call.
pub const MAX_PER_CALL: usize = 120;

/// Compact rollup returned by [`summarize_reactions`].
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReactionSummary {
    pub total: usize,
    pub unread: usize,
    pub marks: usize,
    pub counts: BTreeMap<String, usize>,
    pub lines: Vec<String>,
}

fn is_mark_kind(kind: &str) -> bool {
    matches!(kind, "good" | "bad")
}

fn round_tenth(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}

fn empty_track() -> Value {
    json!({
        "entries": [],
        "nextId": 1u64,
        "readId": 0u64,
    })
}

fn read_track(state: &AgentState) -> Value {
    match state.extra.get("reactions") {
        Some(v) if v.get("entries").and_then(Value::as_array).is_some() => v.clone(),
        _ => empty_track(),
    }
}

fn entry_id_num(entry: &Value) -> u64 {
    entry
        .get("id")
        .and_then(Value::as_str)
        .and_then(|s| s.strip_prefix('R'))
        .and_then(|n| n.parse::<u64>().ok())
        .unwrap_or(0)
}

fn entry_time(entry: &Value) -> f64 {
    let kind = entry.get("kind").and_then(Value::as_str).unwrap_or("");
    if kind == "pause" {
        entry.get("t").and_then(Value::as_f64).unwrap_or(0.0)
    } else if is_mark_kind(kind) {
        entry.get("b").and_then(Value::as_f64).unwrap_or(0.0)
    } else {
        let a = entry.get("a").and_then(Value::as_f64).unwrap_or(0.0);
        let b = entry.get("b").and_then(Value::as_f64).unwrap_or(a);
        (a + b) * 0.5
    }
}

/// Top visible video or image layer under `time` in `scene`, if any.
pub fn shot_at(scene: &Scene, time: f64) -> Option<Value> {
    for layer in scene.layers.iter().rev() {
        if !matches!(layer.layer_type, LayerType::Video | LayerType::Image) {
            continue;
        }
        if !layer.visible || !visible_by_operations(&layer.animations, time) {
            continue;
        }
        if layer.layer_type == LayerType::Video && layer.media_start.is_finite() {
            let end = if layer.media_duration > 0.0 {
                layer.media_start + layer.media_duration
            } else {
                f64::INFINITY
            };
            if time < layer.media_start - 1e-6 || time > end + 1e-6 {
                continue;
            }
        }
        let source = if layer.layer_type == LayerType::Video {
            let speed = layer.media_speed.unwrap_or(1.0);
            let offset = if layer.media_offset.is_finite() {
                layer.media_offset
            } else {
                0.0
            };
            let start = if layer.media_start.is_finite() {
                layer.media_start
            } else {
                0.0
            };
            Some(round_tenth(offset + (time - start) * speed))
        } else {
            None
        };
        return Some(json!({
            "layer": layer.id,
            "name": layer.name,
            "src": if layer.src.is_empty() { Value::Null } else { json!(layer.src) },
            "source": source,
        }));
    }
    None
}

fn clean_entry(raw: &Value, doc: &Document, rev: u64) -> Option<Value> {
    let kind = raw.get("kind").and_then(Value::as_str)?;
    if !REACTION_KINDS.contains(&kind) {
        return None;
    }
    let scene_req = raw.get("scene").and_then(Value::as_str);
    let scene = scene_req
        .and_then(|sid| doc.scenes.iter().find(|s| s.id == sid))
        .or_else(|| (doc.scenes.len() == 1).then(|| &doc.scenes[0]))?;

    let dur = scene.duration.max(0.0);
    let clamp_t = |v: f64| round_tenth(v.clamp(0.0, dur));
    let entry_rev = raw
        .get("rev")
        .and_then(Value::as_u64)
        .unwrap_or(rev);

    let mut obj = serde_json::Map::new();
    obj.insert("kind".to_string(), json!(kind));
    obj.insert("scene".to_string(), json!(scene.id));
    obj.insert("rev".to_string(), json!(entry_rev));

    if kind == "pause" {
        let t = clamp_t(raw.get("t").and_then(Value::as_f64).unwrap_or(0.0));
        let s = round_tenth(
            raw.get("s")
                .and_then(Value::as_f64)
                .unwrap_or(0.0)
                .clamp(0.0, 3600.0),
        );
        obj.insert("t".to_string(), json!(t));
        obj.insert("s".to_string(), json!(s));
    } else if kind != "through" {
        let a_raw = raw
            .get("a")
            .or_else(|| raw.get("t"))
            .and_then(Value::as_f64)
            .unwrap_or(0.0);
        let b_raw = raw
            .get("b")
            .or_else(|| raw.get("t"))
            .and_then(Value::as_f64)
            .unwrap_or(a_raw);
        let a = clamp_t(a_raw);
        let b = clamp_t(b_raw);
        obj.insert("a".to_string(), json!(a.min(b)));
        obj.insert("b".to_string(), json!(a.max(b)));
        if is_mark_kind(kind) {
            let playing = raw.get("playing").and_then(Value::as_bool).unwrap_or(false);
            obj.insert("playing".to_string(), json!(playing));
        }
    }

    let val = Value::Object(obj);
    if kind != "through"
        && kind != "played"
        && entry_rev == rev
        && let Some(shot) = shot_at(scene, entry_time(&val))
    {
        let mut with_shot = val;
        if let Some(map) = with_shot.as_object_mut() {
            map.insert("shot".to_string(), shot);
        }
        return Some(with_shot);
    }
    Some(val)
}

/// Record a batch of reaction entries, removals, or a full clear into `state`.
/// Returns `{ kept, removed, cleared }`.
pub fn record_reactions(state: &mut AgentState, input: &Value, doc: &Document, rev: u64) -> Value {
    let mut track = read_track(state);
    let next_id_start = track.get("nextId").and_then(Value::as_u64).unwrap_or(1);

    if input.get("clear").and_then(Value::as_bool) == Some(true) {
        let cleared = track
            .get("entries")
            .and_then(Value::as_array)
            .map_or(0, Vec::len);
        state.extra.insert(
            "reactions".to_string(),
            json!({
                "entries": [],
                "nextId": next_id_start,
                "readId": next_id_start.saturating_sub(1),
            }),
        );
        return json!({ "kept": 0, "removed": 0, "cleared": cleared });
    }

    let mut entries = track
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let mut next_id = next_id_start;
    let read_id = track.get("readId").and_then(Value::as_u64).unwrap_or(0);

    let remove_ids: HashSet<String> = input
        .get("remove")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(ToString::to_string)
                .collect()
        })
        .unwrap_or_default();

    let before = entries.len();
    if !remove_ids.is_empty() {
        entries.retain(|entry| {
            let id = entry.get("id").and_then(Value::as_str).unwrap_or("");
            let client = entry.get("client").and_then(Value::as_str).unwrap_or("");
            !remove_ids.contains(id) && !remove_ids.contains(client)
        });
    }
    let removed = before.saturating_sub(entries.len());

    let now_iso = Utc::now().to_rfc3339();
    let mut kept = 0usize;
    if let Some(raw_entries) = input.get("entries").and_then(Value::as_array) {
        for raw in raw_entries.iter().take(MAX_PER_CALL) {
            if let Some(mut cleaned) = clean_entry(raw, doc, rev) {
                if let Some(map) = cleaned.as_object_mut() {
                    map.insert("id".to_string(), json!(format!("R{next_id}")));
                    next_id += 1;
                    if let Some(client_id) = raw.get("id").and_then(Value::as_str)
                        && client_id.len() <= 40
                    {
                        map.insert("client".to_string(), json!(client_id));
                    }
                    map.insert("at".to_string(), json!(now_iso));
                }
                entries.push(cleaned);
                kept += 1;
            }
        }
    }

    // Cap explicit marks to MAX_MARKS (keep newest).
    let mark_indices: Vec<usize> = entries
        .iter()
        .enumerate()
        .filter(|(_, e)| {
            e.get("kind")
                .and_then(Value::as_str)
                .is_some_and(is_mark_kind)
        })
        .map(|(i, _)| i)
        .collect();
    if mark_indices.len() > MAX_MARKS {
        let drop_set: HashSet<usize> = mark_indices[..mark_indices.len() - MAX_MARKS]
            .iter()
            .copied()
            .collect();
        let mut idx = 0usize;
        entries.retain(|_| {
            let keep = !drop_set.contains(&idx);
            idx += 1;
            keep
        });
    }

    // Cap total ring buffer to MAX_REACTIONS (keep newest).
    if entries.len() > MAX_REACTIONS {
        let drop_n = entries.len() - MAX_REACTIONS;
        entries.drain(0..drop_n);
    }

    track = json!({
        "entries": entries,
        "nextId": next_id,
        "readId": read_id,
    });
    state.extra.insert("reactions".to_string(), track);
    json!({ "kept": kept, "removed": removed, "cleared": 0 })
}

/// Mark all recorded reactions as read and return how many unread entries were cleared.
pub fn mark_reactions_read(state: &mut AgentState) -> usize {
    let mut track = read_track(state);
    let next_id = track.get("nextId").and_then(Value::as_u64).unwrap_or(1);
    let old_read = track.get("readId").and_then(Value::as_u64).unwrap_or(0);
    let unread = track
        .get("entries")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|entry| entry_id_num(entry) > old_read)
                .count()
        })
        .unwrap_or(0);
    if let Some(map) = track.as_object_mut() {
        map.insert("readId".to_string(), json!(next_id.saturating_sub(1)));
    }
    state.extra.insert("reactions".to_string(), track);
    unread
}

/// Return only the viewer's explicit `good`/`bad` marks (never the viewing log).
pub fn reaction_marks(state: &AgentState) -> Vec<Value> {
    let track = read_track(state);
    track
        .get("entries")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter(|e| {
                    e.get("kind")
                        .and_then(Value::as_str)
                        .is_some_and(is_mark_kind)
                })
                .cloned()
                .collect()
        })
        .unwrap_or_default()
}

/// Summarize reactions into counts and compact plain-language fact lines.
pub fn summarize_reactions(state: &AgentState, only_unread: bool) -> ReactionSummary {
    let track = read_track(state);
    let read_id = track.get("readId").and_then(Value::as_u64).unwrap_or(0);
    let all = track
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let total = all.len();
    let unread = all.iter().filter(|e| entry_id_num(e) > read_id).count();
    let marks = all
        .iter()
        .filter(|e| {
            e.get("kind")
                .and_then(Value::as_str)
                .is_some_and(is_mark_kind)
        })
        .count();

    let mut counts: BTreeMap<String, usize> = BTreeMap::new();
    let mut lines = Vec::new();
    for entry in &all {
        if only_unread && entry_id_num(entry) <= read_id {
            continue;
        }
        let kind = entry
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("unknown");
        *counts.entry(kind.to_string()).or_insert(0) += 1;
    }

    if let Some(&n) = counts.get("through") {
        lines.push(format!("played through {n} time(s)"));
    }
    for kind in ["good", "bad", "again", "skip", "pause"] {
        if let Some(&n) = counts.get(kind) {
            lines.push(format!("{kind}: {n}"));
        }
    }

    ReactionSummary {
        total,
        unread,
        marks,
        counts,
        lines,
    }
}

/// Return compact reaction note lines near `time` (within `window_secs`) for `look review`.
pub fn reactions_at_time(
    state: &AgentState,
    scene_id: &str,
    time: f64,
    window_secs: f64,
) -> Vec<String> {
    let track = read_track(state);
    let read_id = track.get("readId").and_then(Value::as_u64).unwrap_or(0);
    let entries = track
        .get("entries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();

    let mut out = Vec::new();
    for entry in entries {
        if entry_id_num(&entry) <= read_id {
            continue;
        }
        if entry.get("scene").and_then(Value::as_str) != Some(scene_id) {
            continue;
        }
        let kind = entry.get("kind").and_then(Value::as_str).unwrap_or("");
        if kind == "played" || kind == "through" {
            continue;
        }
        let t = entry_time(&entry);
        if (t - time).abs() <= window_secs {
            out.push(format!("reaction: {kind} @ {:.1}s", t));
            if out.len() >= 3 {
                break;
            }
        }
    }
    out
}
