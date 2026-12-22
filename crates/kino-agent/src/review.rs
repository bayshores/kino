//! `look {mode:"review"}` and the unreviewed-moments gate on final renders.
//!
//! A review shows the moments of a scene where something can go wrong: every cut, every effect,
//! the start, middle and end of every big move (and of every set piece a `move` op built), every
//! caption or title as it lands and changes, and one frame in each quiet stretch over 3 s.
//!
//! Each moment gets a key: its time and a hash of what is on screen then (the scene's background
//! and every visible layer as it is evaluated then, with the animations running then). An edit
//! elsewhere in the video leaves the key alone, so a second review shows only the moments whose
//! picture could have changed. The agent state keeps the keys the agent has seen (`reviews`
//! {sceneId: {rev, seen}}), and a final render of the whole video asks that every current
//! moment's key is among them.

use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

use kino_anim::{
    EvalContext, ExpandComponentsOptions, animation_tree_entries, evaluate_layer, evaluate_scene,
    expand_components, media_playback_range,
};
use kino_audio_plan::{scene_times, shown_with_groups};
use kino_ops::world_matrix_of;
use kino_quality::check_view::{CheckViewOptions, create_check_view};
use kino_quality::{DrawnPace, Finding, Severity, has_text_changes, shown_text_at};
use kino_render_gpu::ffmpeg_pipe::{RgbaFrameBuffer, probe_media};
use kino_render_gpu::look::{
    LookTile, ReviewEntry, SEAM_EDGE, SEAM_OFFSETS, build_review_thumb, compose_review_pages,
    compose_sheet, render_single_frame, review_columns, tile_size,
};
use kino_render_gpu::shot_detect::{ShotDetectionOptions, find_shots_ffmpeg};
use kino_render_gpu::{CompositorFrameRenderer, FfmpegPipeConfig, RenderFrameOptions};
use kino_schema::{Animation, Document, Layer, LayerType, Scene};
use kino_store::{AgentCodes, AgentState};
use kino_text::FontRegistry;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::AgentService;
use crate::check_facts;
use crate::look::cache_picture;
use crate::look_plan::sec;
use crate::motion_trace::motion_trace;
use crate::reactions::reaction_rows_at;
use crate::refs::ref_name;
use crate::stage_media::StageMedia;
use crate::types::{AgentError, ToolResponse};
use crate::viewer::plural;

/// Moments closer than this (seconds) are one frame: the frame of the first.
const MERGE_WINDOW: f64 = 0.35;
/// A stretch with no moment longer than this gets frames of its own (one per QUIET_STEP seconds).
const QUIET_GAP: f64 = 3.0;
const QUIET_STEP: f64 = 6.0;
/// A move is big when the layer's center travels this share of the frame's long edge, its size
/// changes by this factor, or it turns this many degrees.
const BIG_TRAVEL: f64 = 0.08;
const BIG_SCALE: f64 = 1.25;
const BIG_TURN: f64 = 15.0;
/// A shot shorter than this (seconds) is part of a fast montage.
const QUICK_SHOT: f64 = 1.2;
/// The shortest scene shot.
const SHORTEST_SHOT: f64 = 0.2;
/// Scenes shorter than this (seconds) are not gated: a sting or a test card is seen whole.
const REVIEW_SKIP_UNDER: f64 = 5.0;
/// How many keys a project keeps per scene (the newest).
const REVIEW_MEMORY: usize = 3000;
/// The waiver code that lets a final render go without a review (waive_check {code:"review"}).
const REVIEW_WAIVER: &str = "review";
/// Frame sizes: risky moments at full size, quiet ones on compact pages (4 across).
const REVIEW_FULL_EDGE: u32 = 1280;
const REVIEW_COMPACT_EDGE: u32 = 560;
/// Image tokens one call fills, so an answer stays under 8k tokens with its words.
const REVIEW_IMAGE_BUDGET: usize = 6600;
const REVIEW_TARGET_CALLS: usize = 8;
/// About what one frame costs on a page (image tokens, with its label strip).
const FULL_COST: usize = 1200;
const COMPACT_COST: usize = 300;
/// A moment needs at least this risk to be shown at full size.
const FULL_RISK: f64 = 2.0;
/// Events within this of a plate cut share its seam.
const SEAM_MERGE: f64 = 0.1;
/// Rows on one page, by size.
const FULL_ROWS: usize = 2;
const COMPACT_ROWS: usize = 5;
/// The person's reactions shown on one review call.
const REACTIONS_MOST: usize = 3;

/// How risky each kind of moment is (`KIND_RISK`).
fn kind_risk(kind: &str) -> f64 {
    match kind {
        "first" => 6.0,
        "set piece" | "effect" | "text" => 3.0,
        "cut" => 2.0,
        "move" | "in" => 1.0,
        "quick cut" | "show" | "hide" | "last" => 0.5,
        "quiet" => 0.0,
        _ => 1.0,
    }
}

/// One review moment: its time, what happens then, how risky and the key it is remembered by.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Moment {
    pub time: f64,
    pub names: Vec<String>,
    pub kinds: Vec<&'static str>,
    pub key: String,
}

impl Moment {
    /// "8.45s cut to shot 3; hook in" (at most 3 names).
    pub fn words(&self) -> String {
        let more = if self.names.len() > 3 {
            format!(" +{}", self.names.len() - 3)
        } else {
            String::new()
        };
        let shown = &self.names[..self.names.len().min(3)];
        format!("{}s {}{more}", self.time, shown.join("; "))
    }
}

fn short(text: &str, most: usize) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if words.chars().count() > most {
        format!(
            "{}\u{2026}",
            words.chars().take(most - 1).collect::<String>()
        )
    } else {
        words
    }
}

/// How long an animation runs (`animationLength`): instant kinds and text changes have none.
fn animation_length(animation: &Animation) -> f64 {
    match animation {
        Animation::In(a) | Animation::Out(a) | Animation::Custom(a) => a.duration,
        Animation::Counter(a) => a.duration,
        Animation::Effect(a) => a.duration,
        _ => 0.0,
    }
}

/// Every switched-on animation of a layer, with its span on the scene clock.
fn animations_of(layer: &Layer) -> Vec<(Animation, f64, f64)> {
    let Ok(entries) = animation_tree_entries(&layer.animations, true, false) else {
        return Vec::new();
    };
    entries
        .into_iter()
        .filter(|entry| !matches!(entry.animation, Animation::Composed(_)))
        .map(|entry| {
            let start = entry.animation.start();
            let end = start + animation_length(&entry.animation);
            (entry.animation, sec(start), sec(end))
        })
        .collect()
}

/// Where a layer is at `time`: its center in scene pixels, its size factor and its turn.
fn place_at(layer: &Layer, layers: &[Layer], time: f64) -> ((f64, f64), f64, f64) {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let evaluate = |item: &Layer| {
        evaluate_layer(item, time, &EvalContext::layer_default()).unwrap_or_else(|_| item.clone())
    };
    let mut chain = vec![evaluate(layer)];
    let mut parent = layer.parent_id.as_deref();
    while let Some(id) = parent {
        let Some(found) = by_id.get(id) else { break };
        if chain.iter().any(|l| l.id == found.id) || chain.len() > 32 {
            break;
        }
        chain.push(evaluate(found));
        parent = found.parent_id.as_deref();
    }
    let state = &chain[0];
    let matrix = world_matrix_of(state, &chain).0;
    let x = matrix[0] * state.width / 2.0 + matrix[2] * state.height / 2.0 + matrix[4];
    let y = matrix[1] * state.width / 2.0 + matrix[3] * state.height / 2.0 + matrix[5];
    let size = (matrix[0] * matrix[3] - matrix[1] * matrix[2]).abs().sqrt();
    let turn = matrix[1].atan2(matrix[0]).to_degrees();
    ((x, y), size, turn)
}

/// Whether an animation moves its layer a lot between its start and end.
fn big_move(layer: &Layer, layers: &[Layer], scene: &Scene, start: f64, end: f64) -> bool {
    let (from, from_size, from_turn) = place_at(layer, layers, start);
    let (to, to_size, to_turn) = place_at(layer, layers, end);
    let travel = (to.0 - from.0).hypot(to.1 - from.1) / scene.width.max(scene.height);
    let ratio = if from_size > 1e-6 && to_size > 1e-6 {
        (to_size / from_size).max(from_size / to_size)
    } else {
        1.0
    };
    let mut turn = (to_turn - from_turn).abs() % 360.0;
    if turn > 180.0 {
        turn = 360.0 - turn;
    }
    travel >= BIG_TRAVEL || ratio >= BIG_SCALE || turn >= BIG_TURN
}

/// Scene shots as `[start, end]`: a video layer's Play range ends and the
/// cuts inside its file (`file_cuts`: the file shots' starts after the first, when known), and the
/// cuts its programs draw (`drawn_cuts`).
pub(crate) fn scene_shots(
    scene: &Scene,
    drawn_cuts: &[f64],
    file_cuts: impl Fn(&Layer) -> Option<Vec<f64>>,
) -> Vec<(f64, f64)> {
    let duration = scene.duration;
    let mut points = drawn_cuts.to_vec();
    for layer in &scene.layers {
        if layer.layer_type != LayerType::Video || !shown_with_groups(&scene.layers, layer) {
            continue;
        }
        let Some(range) = media_playback_range(layer, duration) else {
            continue;
        };
        for end in [range.start, range.end] {
            if end > 0.0 && end < duration {
                points.push((end * 1000.0).round() / 1000.0);
            }
        }
        if let Some(cuts) = file_cuts(layer) {
            points.extend(scene_times(layer, duration, &cuts));
        }
    }
    points.sort_by(f64::total_cmp);
    let mut starts = vec![0.0];
    for point in points {
        let last = *starts.last().unwrap_or(&0.0);
        if point - last < SHORTEST_SHOT || duration - point < SHORTEST_SHOT {
            continue;
        }
        starts.push(point);
    }
    let ends: Vec<f64> = starts.iter().skip(1).copied().chain([duration]).collect();
    starts.into_iter().zip(ends).collect()
}

/// The review moments of a scene (components already drawn out), sorted and merged, between
/// `from` and `to`; keys are left empty. `name(id)` names a layer.
pub(crate) fn review_events(
    scene: &Scene,
    shots: &[(f64, f64)],
    fps: f64,
    (from, to): (f64, f64),
    pace: &DrawnPace,
    name: impl Fn(&str) -> String,
) -> Vec<Moment> {
    let frame = 1.0 / fps.max(1.0);
    let last = (scene.duration - frame).max(0.0);
    let mut raw: Vec<(f64, String, &'static str)> = Vec::new();
    let mut add = |time: f64, words: String, kind: &'static str| {
        if time.is_finite() {
            raw.push((sec(time.max(0.0).min(last)), words, kind));
        }
    };
    add(0.0, "first frame".into(), "first");
    add(last, "last frame".into(), "last");
    // Cuts in the footage: the first frame of each new shot. A cut inside a fast montage (both
    // shots under QUICK_SHOT) is one of many alike.
    let length = |shot: &(f64, f64)| shot.1 - shot.0;
    for (index, shot) in shots.iter().enumerate().skip(1) {
        let quick = length(shot) < QUICK_SHOT && length(&shots[index - 1]) < QUICK_SHOT;
        let kind = if quick { "quick cut" } else { "cut" };
        add(shot.0 + frame, format!("cut to shot {}", index + 1), kind);
    }
    // Set pieces a move op built: where each starts, its middle and where it ends.
    for piece in scene.moves.iter().flatten() {
        let (Some(start), Some(end)) = (piece.start, piece.end) else {
            continue;
        };
        add(start + frame, format!("{} starts", piece.name), "set piece");
        if end - start >= 0.4 {
            add(
                (start + end) / 2.0,
                format!("{} middle", piece.name),
                "set piece",
            );
        }
        add(end, format!("{} ends", piece.name), "set piece");
    }
    let layers = &scene.layers;
    for layer in layers {
        if layer.layer_type == LayerType::Audio || !layer.visible {
            continue;
        }
        let label = name(&layer.id);
        let is_text = layer.layer_type == LayerType::Text;
        let words = if is_text {
            format!("\"{}\"", short(&layer.text, 28))
        } else {
            label.clone()
        };
        for (animation, start, end) in animations_of(layer) {
            match &animation {
                Animation::Show(_) => {
                    if start > 0.0 {
                        let kind = if is_text { "text" } else { "show" };
                        add(start + frame, format!("{words} shows"), kind);
                    }
                    continue;
                }
                Animation::Hide(_) => {
                    if start > 0.0 && start < scene.duration {
                        add(start + frame, format!("{label} cut away"), "hide");
                    }
                    continue;
                }
                Animation::ChangeText(change) => {
                    let settle = change.out.as_ref().map_or(0.0, |e| e.duration)
                        + change.in_effect.as_ref().map_or(0.0, |e| e.duration);
                    let text = short(&change.text, 28);
                    add(
                        start + settle + 0.04,
                        format!("text changes to \"{text}\""),
                        "text",
                    );
                    continue;
                }
                Animation::Effect(effect) => {
                    if end - start >= 0.1 {
                        let what = format!("{} on {label}", effect.effect);
                        add((start + end) / 2.0, what, "effect");
                    }
                    continue;
                }
                Animation::In(_) => {
                    // A caption or title is checked once it has landed; anything else too.
                    let (what, kind) = if is_text {
                        (format!("text in {words}"), "text")
                    } else {
                        (format!("{label} in"), "in")
                    };
                    add(end + 0.04, what, kind);
                    if end - start >= 0.3 && big_move(layer, layers, scene, start, end) {
                        add(
                            start + (end - start) * 0.3,
                            format!("{label} entering"),
                            "move",
                        );
                    }
                    continue;
                }
                _ => {}
            }
            if end - start < 0.05 || !big_move(layer, layers, scene, start, end) {
                continue;
            }
            let what = if matches!(animation, Animation::Out(_)) {
                "exit"
            } else {
                "move"
            };
            let lead = 0.1_f64.min((end - start) * 0.15);
            add(start + lead, format!("{label} {what} starts"), "move");
            if end - start >= 0.4 {
                add(
                    (start + end) / 2.0,
                    format!("{label} {what} middle"),
                    "move",
                );
            }
            add(
                (end + 0.02).min(scene.duration),
                format!("{label} {what} ends"),
                "move",
            );
        }
    }
    raw.sort_by(|a, b| a.0.total_cmp(&b.0));
    // Moments closer than MERGE_WINDOW join the first of their group.
    let mut merged: Vec<Moment> = Vec::new();
    for (time, words, kind) in raw {
        if let Some(group) = merged.last_mut()
            && time - group.time < MERGE_WINDOW
        {
            if !group.names.contains(&words) {
                group.names.push(words);
            }
            if !group.kinds.contains(&kind) {
                group.kinds.push(kind);
            }
            continue;
        }
        merged.push(Moment {
            time,
            names: vec![words],
            kinds: vec![kind],
            key: String::new(),
        });
    }
    // One frame per QUIET_STEP seconds in each gap over QUIET_GAP: no layer starts anything there,
    // so it is a quiet stretch unless a program draws movement in it.
    let mut quiet = Vec::new();
    for pair in merged.windows(2) {
        let gap = pair[1].time - pair[0].time;
        if gap <= QUIET_GAP {
            continue;
        }
        let count = (gap / QUIET_STEP).ceil() as usize;
        for step in 1..=count {
            let time = sec(pair[0].time + gap * step as f64 / (count + 1) as f64);
            let drawn = (pace.most_changed(time - 0.25, time + 0.25))
                .filter(|share| DrawnPace::moves(*share));
            let (words, kind) = match drawn {
                Some(share) => {
                    let share = (share * 100.0).round().max(1.0);
                    (format!("drawn movement, {share}% changes"), "move")
                }
                None => ("quiet stretch".into(), "quiet"),
            };
            quiet.push(Moment {
                time,
                names: vec![words],
                kinds: vec![kind],
                key: String::new(),
            });
        }
    }
    merged.extend(quiet);
    merged.sort_by(|a, b| a.time.total_cmp(&b.time));
    merged.retain(|m| m.time >= from - 1e-6 && m.time <= to + 1e-6);
    merged
}

/// The fonts `scene`'s text cannot be drawn in, as "family/weight/style" joined with ","
/// (`missingDocumentFonts` over the drawn scene): each text layer and each text range that sets a
/// font, once per font, in the order they are first met.
pub(crate) fn missing_fonts(scene: &Scene, fonts: &FontRegistry) -> String {
    let mut missing: Vec<String> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut site = |family: &str, source: &str, weight: f64, style: kino_schema::FontStyle| {
        let weight = if weight == 0.0 || !weight.is_finite() {
            400.0
        } else {
            weight
        };
        let italic = style == kino_schema::FontStyle::Italic;
        let spec = kino_text::FontSpec {
            family: family.to_string(),
            weight,
            style: if italic {
                kino_text::FontStyle::Italic
            } else {
                kino_text::FontStyle::Normal
            },
            source: (!source.is_empty()).then(|| source.to_string()),
            axes: Default::default(),
            animated_axes: false,
        };
        if fonts.resolve(&spec).is_ok()
            || !seen.insert(format!("{family}\n{source}\n{weight}\n{italic}"))
        {
            return;
        }
        let style = if italic { "italic" } else { "normal" };
        missing.push(format!("{family}/{weight}/{style}"));
    };
    for layer in &scene.layers {
        if layer.layer_type != LayerType::Text {
            continue;
        }
        site(
            &layer.font_family,
            &layer.font_source,
            layer.font_weight,
            layer.font_style,
        );
        for range in layer.text_style_ranges.iter().flatten() {
            let style = &range.style;
            if style.font_family.is_none()
                && style.font_source.is_none()
                && style.font_weight.is_none()
                && style.font_style.is_none()
            {
                continue;
            }
            site(
                style.font_family.as_deref().unwrap_or(&layer.font_family),
                style.font_source.as_deref().unwrap_or(&layer.font_source),
                style.font_weight.unwrap_or(layer.font_weight),
                style.font_style.unwrap_or(layer.font_style),
            );
        }
    }
    missing.join(",")
}

/// What is on screen at `time`, as a short hash: the scene's background and the fonts it cannot
/// draw (`missing`), then each visible layer as it is evaluated then, the animations running then
/// and, for a text layer that changes its words, the words it shows then (its effects' stagger
/// counted on the text laid out with `fonts`).
pub(crate) fn frame_signature(
    scene: &Scene,
    time: f64,
    missing: &str,
    fonts: Option<&FontRegistry>,
) -> String {
    let background = json!([
        scene.width,
        scene.height,
        scene.background,
        scene.background_enabled,
        scene.background_animations
    ]);
    let mut parts = vec![background.to_string(), missing.to_string()];
    let evaluated = evaluate_scene(scene, time).ok();
    for (index, layer) in scene.layers.iter().enumerate() {
        if layer.layer_type == LayerType::Audio {
            continue;
        }
        let mut state = evaluated
            .as_ref()
            .and_then(|s| s.layers.get(index))
            .cloned()
            .unwrap_or_else(|| layer.clone());
        // A hidden layer, or one at opacity 0 (before its fade in), draws nothing.
        if !state.visible || state.opacity == 0.0 {
            continue;
        }
        state.animations.clear();
        let spans = animations_of(layer);
        let running: Vec<&Animation> = spans
            .iter()
            .filter(|(_, start, end)| *start <= time + 1e-6 && time <= end + 1e-6)
            .map(|(a, _, _)| a)
            .collect();
        let text = (layer.layer_type == LayerType::Text && has_text_changes(layer))
            .then(|| shown_text_at(layer, time, fonts));
        parts.push(json!([layer.id, state, running, text]).to_string());
    }
    let digest = Sha256::digest(format!("{time}\n{}", parts.join("\n")).as_bytes());
    let hex: String = digest.iter().map(|b| format!("{b:02x}")).collect();
    hex[..24].to_string()
}

/// The key a reviewed moment is remembered by.
fn review_key(time: f64, signature: &str) -> String {
    format!("{}|{signature}", sec(time))
}

/// The keys of a scene the agent has reviewed.
fn seen_keys(state: &AgentState, scene_id: &str) -> HashSet<String> {
    let seen = state
        .extra
        .get("reviews")
        .and_then(|r| r[scene_id]["seen"].as_array());
    seen.map_or_else(HashSet::new, |seen| {
        seen.iter()
            .filter_map(Value::as_str)
            .map(ToString::to_string)
            .collect()
    })
}

/// Adds `keys` to a scene's remembered list, keeping the newest REVIEW_MEMORY.
fn remember_reviewed(list: &[Value], keys: &[String]) -> Vec<String> {
    let mut kept: Vec<String> = list
        .iter()
        .filter_map(Value::as_str)
        .filter(|key| !keys.iter().any(|k| k == key))
        .map(ToString::to_string)
        .chain(keys.iter().cloned())
        .collect();
    let over = kept.len().saturating_sub(REVIEW_MEMORY);
    kept.drain(..over);
    kept
}

/// Clips over 1080p on their long side are never decoded for shot detection (no 4K decode).
pub(crate) const MAX_SHOT_DECODE_EDGE: f64 = 1920.0;

/// Serializes on-demand FFmpeg decode/shot-detect work so FFmpeg never runs in parallel across
/// calls or modules.
pub(crate) static SHOT_DETECT_LOCK: Mutex<()> = Mutex::new(());

/// The cuts inside a clip's file, or why they are unknown.
#[derive(Debug, Clone, Default)]
pub(crate) struct FileShots {
    pub cuts: Option<Vec<f64>>,
    pub reason: Option<String>,
}

fn saved_cuts_of(record: &kino_store::MediaRecord) -> Option<Vec<f64>> {
    let shots = record.extra.get("shots")?.as_array()?;
    Some(
        shots
            .iter()
            .skip(1)
            .filter_map(|s| s["start"].as_f64())
            .collect(),
    )
}

/// The cuts inside a clip's file, from the shots kept when it was imported (no FFmpeg run).
fn file_cuts(svc: &AgentService, layer: &Layer) -> Option<Vec<f64>> {
    let id = kino_store::parse_media_source(&layer.src)?.id;
    let record = svc.media().read_record(&id).ok().flatten()?;
    saved_cuts_of(&record)
}

/// True when a video of `width` x `height` exceeds 1080p on its long side and must not be decoded.
pub(crate) fn exceeds_shot_decode_limit(width: f64, height: f64) -> bool {
    width.is_finite() && height.is_finite() && width.max(height) > MAX_SHOT_DECODE_EDGE
}

/// Returns the cuts inside a video clip's file (`shots` starts after the first shot). If the
/// clip's record has no saved `shots` yet (and no saved `shotsError`), runs FFmpeg shot detection
/// once (never decoding 4K, serialized one job at a time) and saves the result back to the
/// clip's media record sidecar (`<id>.json`).
pub(crate) async fn ensure_file_shots(svc: &AgentService, src: &str) -> FileShots {
    let Some(id) = kino_store::parse_media_source(src)
        .map(|parsed| parsed.id)
        .filter(|id| kino_store::is_valid_media_id(id))
    else {
        return FileShots {
            cuts: None,
            reason: Some("not in kino's media library".to_string()),
        };
    };
    let Some(record) = svc.media().read_record(&id).ok().flatten() else {
        return FileShots {
            cuts: None,
            reason: Some("not in kino's media library".to_string()),
        };
    };
    if !record
        .mime
        .as_deref()
        .is_some_and(|mime| mime.starts_with("video/"))
    {
        return FileShots {
            cuts: None,
            reason: Some("not a video".to_string()),
        };
    }
    if let Some(cuts) = saved_cuts_of(&record) {
        return FileShots {
            cuts: Some(cuts),
            reason: None,
        };
    }
    if let Some(err) = record.extra.get("shotsError").and_then(Value::as_str) {
        return FileShots {
            cuts: None,
            reason: Some(err.to_string()),
        };
    }
    let path = svc.media().media_path(&id);
    if !path.is_file() {
        return FileShots {
            cuts: None,
            reason: Some("file is missing from media library".to_string()),
        };
    }
    let clip_name = record.name.clone().unwrap_or_else(|| id.clone());
    let rec_width = record.extra.get("width").and_then(Value::as_f64);
    let rec_height = record.extra.get("height").and_then(Value::as_f64);
    let rec_duration = record.extra.get("duration").and_then(Value::as_f64);

    // Check saved dimensions before spawning any worker; refuse 4K without decoding.
    if let (Some(w), Some(h)) = (rec_width, rec_height)
        && exceeds_shot_decode_limit(w, h)
    {
        let reason = format!(
            "{clip_name} is {}x{}; clips are measured up to 1080p (no 4K decoding)",
            w.round() as u32,
            h.round() as u32
        );
        let saved_reason = reason.clone();
        let _ = svc
            .media()
            .update_record(&id, move |current| {
                let mut next = current.clone();
                next.extra
                    .insert("shotsError".to_string(), json!(saved_reason));
                Some(next)
            })
            .await;
        return FileShots {
            cuts: None,
            reason: Some(reason),
        };
    }

    let path_for_run = path.clone();
    let clip_name_for_run = clip_name.clone();
    let detected = tokio::task::spawn_blocking(move || {
        let _guard = SHOT_DETECT_LOCK
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        let ffmpeg = FfmpegPipeConfig::default();
        // If dimensions were not saved on the record, read stream headers via ffprobe (no decode).
        let (width, height, duration) = if rec_width.is_some() && rec_height.is_some() {
            (rec_width, rec_height, rec_duration)
        } else {
            match probe_media(&ffmpeg, &path_for_run) {
                Ok(probe) => (
                    probe.width.map(f64::from),
                    probe.height.map(f64::from),
                    rec_duration.or(probe.duration_secs),
                ),
                Err(_) => (rec_width, rec_height, rec_duration),
            }
        };
        let (Some(w), Some(h)) = (width, height) else {
            return Err((
                false,
                format!(
                    "{clip_name_for_run} dimensions could not be read; skipped shot detection to avoid decoding 4K"
                ),
            ));
        };
        if exceeds_shot_decode_limit(w, h) {
            return Err((
                true,
                format!(
                    "{clip_name_for_run} is {}x{}; clips are measured up to 1080p (no 4K decoding)",
                    w.round() as u32,
                    h.round() as u32
                ),
            ));
        }
        let options = ShotDetectionOptions {
            duration,
            ..ShotDetectionOptions::default()
        };
        find_shots_ffmpeg(&ffmpeg, &path_for_run, options).map_err(|error| {
            let text = error.to_string();
            let line: String = text
                .lines()
                .next()
                .unwrap_or("unknown reason")
                .chars()
                .take(200)
                .collect();
            let persist = !line.starts_with("failed to spawn ffmpeg");
            (persist, line)
        })
    })
    .await;

    match detected {
        Ok(Ok(found)) => {
            let cuts: Vec<f64> = found.shots.iter().skip(1).map(|s| s.start).collect();
            let shots_val = json!(found.shots);
            let mut holds_val = json!(found.holds);
            holds_val["fps"] = json!(found.fps);
            let found_val = json!(found.found);
            let _ = svc
                .media()
                .update_record(&id, move |current| {
                    let mut next = current.clone();
                    next.extra.insert("shots".to_string(), shots_val);
                    next.extra.insert("holds".to_string(), holds_val);
                    next.extra.insert("shotsFound".to_string(), found_val);
                    next.extra.remove("shotsError");
                    Some(next)
                })
                .await;
            FileShots {
                cuts: Some(cuts),
                reason: None,
            }
        }
        Ok(Err((persist, line))) => {
            if persist {
                let saved_line = line.clone();
                let _ = svc
                    .media()
                    .update_record(&id, move |current| {
                        let mut next = current.clone();
                        next.extra
                            .insert("shotsError".to_string(), json!(saved_line));
                        Some(next)
                    })
                    .await;
            }
            FileShots {
                cuts: None,
                reason: Some(line),
            }
        }
        Err(join_err) => FileShots {
            cuts: None,
            reason: Some(format!("shot detection worker failed: {join_err}")),
        },
    }
}

/// Expands `scene` and resolves its shots (running on-demand shot detection once on any visible
/// video clip without saved shots, never in parallel and never decoding 4K). Also returns the
/// `shots in <name> unknown: <reason>` lines for clips whose shots could not be read.
pub(crate) async fn scene_shots_for(
    svc: &AgentService,
    doc: &Document,
    scene: &Scene,
) -> (Scene, Vec<(f64, f64)>, Vec<String>) {
    let options = ExpandComponentsOptions {
        selected_id: None,
        fresh_ids: false,
        camera: false,
        fonts: None,
    };
    let drawn = expand_components(doc, &scene.id, &options).unwrap_or_else(|_| scene.clone());
    let mut files: HashMap<String, FileShots> = HashMap::new();
    let mut unknown_order: Vec<String> = Vec::new();
    for layer in &drawn.layers {
        if layer.layer_type == LayerType::Video
            && layer.visible
            && !layer.src.is_empty()
            && !files.contains_key(&layer.src)
        {
            let found = ensure_file_shots(svc, &layer.src).await;
            if found.cuts.is_none() {
                unknown_order.push(layer.src.clone());
            }
            files.insert(layer.src.clone(), found);
        }
    }
    let programs = crate::check::drawn_cuts_for(svc, doc, scene).await;
    let shots = scene_shots(&drawn, &programs, |layer| {
        files.get(&layer.src).and_then(|f| f.cuts.clone())
    });
    let mut unknown_lines = Vec::new();
    for src in unknown_order {
        let name = kino_store::parse_media_source(&src)
            .and_then(|p| svc.media().read_record(&p.id).ok().flatten())
            .and_then(|r| r.name)
            .unwrap_or_else(|| src.strip_prefix("/api/media/").unwrap_or(&src).to_string());
        let reason = files
            .get(&src)
            .and_then(|f| f.reason.as_deref())
            .unwrap_or("not found");
        unknown_lines.push(format!("shots in {name} unknown: {reason}"));
    }
    (drawn, shots, unknown_lines)
}

/// Key moments of an already-expanded scene given its resolved `shots`, from `from` to `to`.
fn keyed_moments(
    doc: &Document,
    drawn: &Scene,
    shots: &[(f64, f64)],
    codes: &AgentCodes,
    range: (f64, f64),
    fonts: &FontRegistry,
    pace: &DrawnPace,
) -> Vec<Moment> {
    let fps = doc.fps.map_or(30.0, |r| r.as_f64());
    let mut moments = review_events(drawn, shots, fps, range, pace, |id| ref_name(id, codes));
    let missing = missing_fonts(drawn, fonts);
    for moment in &mut moments {
        moment.key = review_key(
            moment.time,
            &frame_signature(drawn, moment.time, &missing, Some(fonts)),
        );
    }
    moments
}

/// A scene's review moments with their keys, from `from` to `to`, and the drawn-out scene
/// (reading only already-saved shots, never running FFmpeg).
pub(crate) fn scene_moments(
    svc: &AgentService,
    doc: &Document,
    scene: &Scene,
    codes: &AgentCodes,
    range: (f64, f64),
    fonts: &FontRegistry,
) -> (Scene, Vec<Moment>) {
    let options = ExpandComponentsOptions {
        selected_id: None,
        fresh_ids: false,
        camera: false,
        fonts: None,
    };
    let drawn = expand_components(doc, &scene.id, &options).unwrap_or_else(|_| scene.clone());
    let mut files: HashMap<String, Option<Vec<f64>>> = HashMap::new();
    for layer in &drawn.layers {
        if layer.layer_type == LayerType::Video && layer.visible && !files.contains_key(&layer.src)
        {
            files.insert(layer.src.clone(), file_cuts(svc, layer));
        }
    }
    let pace = crate::check::drawn_pace(svc, doc, scene);
    let shots = scene_shots(&drawn, &pace.cuts, |layer| {
        files.get(&layer.src).cloned().flatten()
    });
    let moments = keyed_moments(doc, &drawn, &shots, codes, range, fonts, &pace);
    (drawn, moments)
}

/// The findings that touch `time` (within 0.25 s).
fn findings_at(findings: &[&Finding], time: f64) -> Vec<usize> {
    let margin = 0.25;
    (0..findings.len())
        .filter(|&i| {
            findings[i].at.is_some_and(|at| {
                at - margin <= time && time <= findings[i].until.unwrap_or(at) + margin
            })
        })
        .collect()
}

/// Whether each moment (by key) is shown at full size, worked out over the whole scene so a
/// moment keeps its size from call to call (`reviewSizes`).
fn review_sizes(moments: &[Moment], findings: &[&Finding]) -> HashMap<String, bool> {
    let mut seen_findings = HashSet::new();
    let scored: Vec<(String, f64, usize)> = moments
        .iter()
        .enumerate()
        .map(|(index, moment)| {
            let mut risks: Vec<f64> = moment.kinds.iter().map(|k| kind_risk(k)).collect();
            risks.sort_by(|a, b| b.total_cmp(a));
            let mut risk = risks.first().copied().unwrap_or(1.0)
                + 0.25 * (risks.len().saturating_sub(1)).min(4) as f64;
            for i in findings_at(findings, moment.time) {
                let finding = findings[i];
                let id = format!(
                    "{}|{:?}|{:?}",
                    finding.rule, finding.item_id, finding.layer_id
                );
                if seen_findings.insert(id) {
                    risk += if finding.severity == Severity::Error {
                        8.0
                    } else {
                        4.0
                    };
                }
            }
            (moment.key.clone(), risk, index)
        })
        .collect();
    let room =
        (REVIEW_TARGET_CALLS * REVIEW_IMAGE_BUDGET) as i64 - (moments.len() * COMPACT_COST) as i64;
    let most = (room.max(0) as usize) / (FULL_COST - COMPACT_COST);
    let mut risky: Vec<&(String, f64, usize)> = scored
        .iter()
        .filter(|(_, risk, _)| *risk >= FULL_RISK)
        .collect();
    risky.sort_by(|a, b| b.1.total_cmp(&a.1).then(a.2.cmp(&b.2)));
    let full: HashSet<&String> = risky
        .into_iter()
        .take(most)
        .map(|(key, _, _)| key)
        .collect();
    scored
        .iter()
        .map(|(key, _, _)| (key.clone(), full.contains(key)))
        .collect()
}

/// Whether two review thumbnails show nearly the same picture (`nearDuplicate`): on average under
/// 1.5 levels apart and no cell more than 16; `strict` (a risky moment) under 0.4 and 4.
fn near_duplicate(a: &[u8], b: &[u8], strict: bool) -> bool {
    if a.is_empty() || a.len() != b.len() {
        return false;
    }
    let (mean, most) = if strict { (0.4, 4) } else { (1.5, 16) };
    let mut total = 0u64;
    for (x, y) in a.iter().zip(b) {
        let difference = x.abs_diff(*y);
        if difference > most {
            return false;
        }
        total += u64::from(difference);
    }
    (total as f64 / a.len() as f64) < mean
}

/// Claude's image tokens for a picture (`estimateImageTokens`, high tier): 28 px patches after
/// it shrinks a large picture to at most 2576 px a side and 4784 patches.
fn image_tokens(width: u32, height: u32) -> usize {
    let patches = |w: u32, h: u32| (w as usize).div_ceil(28) * (h as usize).div_ceil(28);
    let fits = |w: u32, h: u32| {
        (w as usize).div_ceil(28) * 28 <= 2576
            && (h as usize).div_ceil(28) * 28 <= 2576
            && patches(w, h) <= 4784
    };
    if width == 0 || height == 0 || fits(width, height) {
        return patches(width, height);
    }
    let (long, short_side) = (width.max(height), width.min(height));
    let aspect = f64::from(long) / f64::from(short_side);
    let other = |l: u32| ((f64::from(l) / aspect).round().max(1.0)) as u32;
    let (mut low, mut high) = (1u32, long);
    while low + 1 < high {
        let mid = low + (high - low) / 2;
        if fits(mid, other(mid)) {
            low = mid;
        } else {
            high = mid;
        }
    }
    patches(low, other(low))
}

/// The seconds `from` and `to` ask for (`stretchBounds`), or None when neither is given.
pub(crate) fn stretch(input: &Value, scene: &Scene) -> Result<Option<(f64, f64)>, AgentError> {
    if input["from"].is_null() && input["to"].is_null() {
        return Ok(None);
    }
    let bound = |key: &str, fallback: f64| match &input[key] {
        Value::Null => Ok(fallback),
        value => crate::viewer::number(value)
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(|v| v.min(scene.duration))
            .ok_or_else(|| {
                AgentError::InvalidInput(format!(
                    "{key} is seconds from the start of the scene (0 or more)."
                ))
            }),
    };
    let (from, to) = (bound("from", 0.0)?, bound("to", scene.duration)?);
    if to <= from {
        return Err(AgentError::InvalidInput(format!(
            "from must be before to, inside the scene (0\u{2013}{}s).",
            scene.duration
        )));
    }
    Ok(Some((from, to)))
}

/// One moment picked for this call.
struct Picked {
    moment: Moment,
    full: bool,
    notes: Vec<String>,
    frame: RgbaFrameBuffer,
    thumb: Vec<u8>,
    n: usize,
}

/// What a review call drew, before it is saved.
struct Drawn {
    picked: Vec<Picked>,
    /// Moments that look the same as the one shown before them, with that one's number.
    same: Vec<(Moment, usize)>,
    seams: Vec<(usize, RgbaFrameBuffer)>,
    /// Pictures, clips or fonts the frames could not draw.
    missing: Vec<String>,
}

/// What one review call works on.
pub(crate) struct ReviewLook<'a> {
    pub svc: &'a AgentService,
    pub project_id: &'a str,
    pub rev: u64,
    pub doc: Arc<Document>,
    pub scene: Scene,
    pub codes: &'a AgentCodes,
    pub state: &'a AgentState,
    pub input: &'a Value,
    /// The kino command asked: it writes its own early next line.
    pub cli: bool,
    /// When true, skip rendering PNG contact-sheet pages and mark unreviewed moments covered.
    pub watch_only: bool,
}

/// Agents read the first lines of an answer.
const FIRST_LINES: usize = 8;

/// `look {mode:"review", scene?, from?, to?}`: the next moments of the scene the agent has not
/// reviewed as they are now, in time order, until the call's image budget is used: risky ones at
/// full size, quiet ones on a compact page, each with the check findings at its time. A frame
/// that looks the same as the one before it is not shown again ("as 3"). Every moment shown, or
/// the same as one shown, counts as reviewed.
pub(crate) async fn look_review(look: ReviewLook<'_>) -> Result<ToolResponse, AgentError> {
    let ReviewLook {
        svc,
        project_id,
        rev,
        doc,
        scene,
        codes,
        state,
        input,
        cli,
        watch_only,
    } = look;
    let range = stretch(input, &scene)?;
    let whole = (0.0, scene.duration);
    let media = StageMedia::new(svc.media());
    let mut fonts = FontRegistry::with_bundled();
    media.register_fonts(&mut fonts, &doc);
    let (drawn_scene, shots, _) = scene_shots_for(svc, &doc, &scene).await;
    let moments = keyed_moments(
        &doc,
        &drawn_scene,
        &shots,
        codes,
        range.unwrap_or(whole),
        &fonts,
        &crate::check::drawn_pace_for(svc, &doc, &scene).await,
    );
    let seen = seen_keys(state, &scene.id);
    let fresh: Vec<Moment> = moments
        .iter()
        .filter(|m| !seen.contains(&m.key))
        .cloned()
        .collect();
    let scene_ref = ref_name(&scene.id, codes);
    let range_words = range
        .map(|(from, to)| format!(" {}\u{2013}{}s", sec(from), sec(to)))
        .unwrap_or_default();
    let place = format!("{scene_ref}{range_words}");
    if fresh.is_empty() {
        let text = format!(
            "review {place} rev {rev}: all {} reviewed as they are now; nothing changed since.",
            plural(moments.len(), "moment")
        );
        let data =
            json!({ "rev": rev, "mode": "review", "events": moments.len(), "shown": 0, "left": 0 });
        return Ok(ToolResponse::ok(data, text));
    }

    // The scene's check findings (not waived, not info), and the motion trace's plate cuts.
    let facts = check_facts::gather(svc, project_id, &doc, state, Some(&fonts));
    let report = svc.cached_data_check(project_id, rev, &doc, &scene, None, &facts)?;
    let view_options = CheckViewOptions {
        fonts: Some(&fonts),
        fps: None,
        reuse: true,
    };
    let plate_cuts = create_check_view(&doc, &scene.id, &view_options)
        .map(|view| motion_trace(&view, 0.0, scene.duration, codes).cut_times())
        .unwrap_or_default();
    let shown: Vec<&Finding> = report
        .findings
        .iter()
        .filter(|f| !f.waived && f.severity != Severity::Info)
        .collect();
    let finding_words = |f: &Finding| {
        let level = if f.severity == Severity::Error {
            "E"
        } else {
            "W"
        };
        let target = f.item_id.as_deref().or(f.layer_id.as_deref());
        let named = target
            .map(|id| format!(" {}", ref_name(id, codes)))
            .unwrap_or_default();
        format!("{level} {}{named}", f.rule)
    };
    let sizes = review_sizes(&moments, &shown);
    let notes: Vec<Vec<String>> = fresh
        .iter()
        .map(|m| {
            findings_at(&shown, m.time)
                .into_iter()
                .map(|i| finding_words(shown[i]))
                .collect()
        })
        .collect();
    let wide: Vec<String> = shown
        .iter()
        .filter(|f| f.at.is_none())
        .take(3)
        .map(|f| finding_words(f))
        .collect();

    if watch_only {
        let mut times: Vec<f64> = fresh.iter().map(|m| m.time).collect();
        times.sort_by(f64::total_cmp);
        let keys: Vec<String> = fresh.iter().map(|m| m.key.clone()).collect();
        let mut text_lines = vec![format!(
            "review {place} rev {rev}: {} marked for native video watch ({} in all).",
            plural(fresh.len(), "moment"),
            moments.len()
        )];
        if !wide.is_empty() {
            text_lines.push(format!("whole scene: {}", wide.join(", ")));
        }
        text_lines.push(crate::returns::scene_returns_line(&scene, &doc.scenes));
        text_lines.extend(svc.bare_lines(project_id, rev, &scene, codes));
        let data = json!({
            "rev": rev,
            "mode": "review",
            "events": moments.len(),
            "shown": 0,
            "same": 0,
            "full": 0,
            "compact": 0,
            "left": 0,
            "pages": [],
            "times": times,
        });
        let scene_id = scene.id.clone();
        svc.agent_state()
            .update(project_id, move |draft| {
                let reviews = draft
                    .extra
                    .entry("reviews".to_string())
                    .or_insert_with(|| json!({}));
                if !reviews.is_object() {
                    *reviews = json!({});
                }
                let old = reviews[&scene_id]["seen"]
                    .as_array()
                    .cloned()
                    .unwrap_or_default();
                reviews[&scene_id] = json!({ "rev": rev, "seen": remember_reviewed(&old, &keys) });
            })
            .await?;
        return Ok(ToolResponse::ok(data, text_lines.join("\n")));
    }

    let worker_doc = Arc::clone(&doc);
    let worker_scene = drawn_scene.clone();
    let worker_fresh = fresh.clone();
    let drawn = tokio::task::spawn_blocking(move || {
        draw_review(
            &media,
            &worker_doc,
            &worker_scene,
            worker_fresh,
            notes,
            &sizes,
            &plate_cuts,
        )
    })
    .await
    .map_err(|e| AgentError::Internal(format!("review worker failed: {e}")))??;

    // Pages: full size first, then compact, numbered in time order across both.
    let data_dir = &svc.config().data_dir;
    let mut paths = Vec::new();
    let mut lines = Vec::new();
    // The person's unread marks, looks-again and skips, each on its nearest moment (at most 3
    // rows a call).
    let mut shown_times: Vec<f64> = drawn.picked.iter().map(|p| p.moment.time).collect();
    shown_times.sort_by(f64::total_cmp);
    let reacted = reaction_rows_at(state, &scene.id, &shown_times, &doc, rev, REACTIONS_MOST);
    let mut page_number = 0;
    for full in [true, false] {
        let entries: Vec<&Picked> = drawn.picked.iter().filter(|p| p.full == full).collect();
        if entries.is_empty() {
            continue;
        }
        let edge = if full {
            REVIEW_FULL_EDGE
        } else {
            REVIEW_COMPACT_EDGE
        };
        let rows = if full { FULL_ROWS } else { COMPACT_ROWS };
        let review_entries: Vec<ReviewEntry> = entries
            .iter()
            .map(|p| ReviewEntry {
                time: p.moment.time,
                label: format!("{} \u{b7} {}", p.n, p.moment.words()),
                notes: p.notes.clone(),
                frame: p.frame.clone(),
            })
            .collect();
        let pages = compose_review_pages(&review_entries, scene.width, scene.height, edge, rows)?;
        let per_page = per_page(&scene, edge, rows);
        for (page, members) in pages.iter().zip(entries.chunks(per_page)) {
            page_number += 1;
            let path = cache_picture(data_dir, project_id, "review", rev, page)?;
            let listed: Vec<String> = members
                .iter()
                .map(|p| format!("{}={}", p.n, p.moment.words()))
                .collect();
            let size = if full { "full size" } else { "compact" };
            lines.push(format!(
                "page {page_number} ({size}) {}: {}",
                path.display(),
                listed.join(" \u{b7} ")
            ));
            for p in members {
                for note in p.notes.iter().take(3) {
                    lines.push(format!("  {} @{}s {note}", p.n, p.moment.time));
                }
            }
            for p in members {
                if let Some((_, words)) = reacted.iter().find(|(time, _)| *time == p.moment.time) {
                    lines.push(format!("  {} @{}s {words}", p.n, p.moment.time));
                }
            }
            paths.push(path);
        }
    }
    if !drawn.seams.is_empty() {
        let (w, h, _) = tile_size(scene.width, scene.height, SEAM_EDGE);
        let tiles: Vec<LookTile> = drawn
            .seams
            .iter()
            .map(|(n, frame)| LookTile {
                frame: frame.clone(),
                label: format!("{n}"),
                crop: None,
            })
            .collect();
        let page = compose_sheet(&tiles, SEAM_OFFSETS.len(), w, h)?;
        let path = cache_picture(data_dir, project_id, "review", rev, &page)?;
        let mut cuts: Vec<String> = Vec::new();
        for (n, _) in &drawn.seams {
            if !cuts.contains(&n.to_string()) {
                cuts.push(n.to_string());
            }
        }
        let offsets: Vec<String> = SEAM_OFFSETS
            .iter()
            .map(|o| {
                if *o > 0.0 {
                    format!("+{o}")
                } else {
                    format!("{o}")
                }
            })
            .collect();
        lines.push(format!(
            "seams {}: a row a cut ({}), frames at {} s: look for a pop, a flash or a brightness jump across it",
            path.display(),
            cuts.join(", "),
            offsets.join(" ")
        ));
        paths.push(path);
    }
    if !drawn.same.is_empty() {
        let words: Vec<String> = drawn
            .same
            .iter()
            .map(|(m, of)| format!("{}s (as {of})", m.time))
            .collect();
        lines.push(format!(
            "same picture as the frame before, counted as reviewed: {}",
            words.join(", ")
        ));
    }
    if !drawn.missing.is_empty() {
        lines.push(format!("Not drawn: {}.", drawn.missing.join("; ")));
    }
    let full = drawn.picked.iter().filter(|p| p.full).count();
    let compact = drawn.picked.len() - full;
    let covered: Vec<&Moment> = drawn
        .picked
        .iter()
        .map(|p| &p.moment)
        .chain(drawn.same.iter().map(|(m, _)| m))
        .collect();
    let left = fresh.len() - covered.len();
    let unchanged = if drawn.same.is_empty() {
        String::new()
    } else {
        format!(", {} unchanged", drawn.same.len())
    };
    let head = format!(
        "review {place} rev {rev}: {} of {} ({} in all): {full} at full size, {compact} compact{unchanged}. Each tile is the whole frame (gray outline), not a crop. Look at each frame closely: type, wrapping, overlaps, framing, empty space, artifacts.",
        covered.len(),
        plural(fresh.len(), "unreviewed moment"),
        moments.len()
    );
    let mut first = Vec::new();
    if !wide.is_empty() {
        first.push(format!("whole scene: {}", wide.join(", ")));
    }
    first.push(if left > 0 {
        format!("{left} more moments to review.")
    } else {
        "Every moment is reviewed. Fix what you saw in one edit; the next review shows only what it changed.".to_string()
    });
    // What comes back in the scene, where the background shows between shots and the strips the
    // full-frame pictures leave, and how much of it is designed when a deck or labeled
    // references stand beside it (sceneReturnsLine, bareGapLines, bareStripLines, madeBesideOf).
    first.push(crate::returns::scene_returns_line(&scene, &doc.scenes));
    first.extend(svc.bare_lines(project_id, rev, &scene, codes));
    if let Some(made) = report
        .made
        .as_ref()
        .filter(|made| made.frames > 0 && (!made.refs.is_empty() || made.deck.is_some()))
    {
        first.push(kino_quality::made_line(made));
    }
    let mut times: Vec<f64> = covered.iter().map(|m| m.time).collect();
    times.sort_by(f64::total_cmp);
    let keys: Vec<String> = covered.iter().map(|m| m.key.clone()).collect();
    let data = json!({
        "rev": rev, "mode": "review", "events": moments.len(), "shown": drawn.picked.len(),
        "same": drawn.same.len(), "full": full, "compact": compact, "left": left,
        "pages": paths, "times": times,
    });
    let next = (left > 0).then(|| {
        let mut fields = vec!["mode:\"review\"".to_string()];
        if doc.scenes.len() > 1 {
            fields.push(format!("scene:\"{scene_ref}\""));
        }
        if let Some((from, to)) = range {
            fields.push(format!("from:{}, to:{}", sec(from), sec(to)));
        }
        format!("look {{{}}}", fields.join(", "))
    });
    let early_at = 1 + first.len();
    let mut text_lines = [vec![head], first, lines].concat();
    // An answer of 8 lines or more carries the short next line right after the scene's lines
    // (the original's early next), so an agent that reads the first lines still sees it. The CLI
    // writes its own on line 2.
    if let Some(next) = next.as_ref()
        && text_lines.len() >= FIRST_LINES
        && !cli
    {
        text_lines.insert(early_at, format!("next: {next}"));
    }
    let mut answer = ToolResponse::ok(data, text_lines.join("\n"));
    if let Some(next) = next {
        answer = answer.with_next(next);
    }
    // One write: the keys this call covered join the scene's reviewed list.
    let scene_id = scene.id.clone();
    svc.agent_state()
        .update(project_id, move |draft| {
            let reviews = draft
                .extra
                .entry("reviews".to_string())
                .or_insert_with(|| json!({}));
            if !reviews.is_object() {
                *reviews = json!({});
            }
            let old = reviews[&scene_id]["seen"]
                .as_array()
                .cloned()
                .unwrap_or_default();
            reviews[&scene_id] = json!({ "rev": rev, "seen": remember_reviewed(&old, &keys) });
        })
        .await?;
    Ok(answer)
}

/// Moments a page of `edge` px frames and `rows` rows holds (as compose_review_pages fills it).
fn per_page(scene: &Scene, edge: u32, rows: usize) -> usize {
    let capped = edge.min(scene.width.max(scene.height).round().max(2.0) as u32);
    let (w, _, _) = tile_size(scene.width, scene.height, capped);
    (review_columns(w) * rows).max(1)
}

/// The image tokens of one size's page with `notes.len()` frames on it; each frame's strip holds
/// its label and up to 3 findings.
fn page_tokens(scene: &Scene, edge: u32, notes: &[usize]) -> usize {
    if notes.is_empty() {
        return 0;
    }
    let capped = edge.min(scene.width.max(scene.height).round().max(2.0) as u32);
    let (w, h, _) = tile_size(scene.width, scene.height, capped);
    let columns = review_columns(w).min(notes.len()).max(1) as u32;
    let lines = 2 + notes.iter().map(|n| (*n).min(3)).max().unwrap_or(0) as u32;
    let rows = notes.len().div_ceil(columns as usize) as u32;
    image_tokens(
        columns * w + (columns - 1) * 8,
        rows * (h + 15 + 28 * lines) + rows.saturating_sub(1) * 8,
    )
}

/// Draws the fresh moments in time order until the call's image budget is used, skipping a frame
/// that looks the same as the one before it, then the seam strips of the cuts among them.
fn draw_review(
    media: &StageMedia,
    doc: &Document,
    scene: &Scene,
    fresh: Vec<Moment>,
    notes: Vec<Vec<String>>,
    sizes: &HashMap<String, bool>,
    plate_cuts: &[f64],
) -> Result<Drawn, AgentError> {
    let fps = doc.fps.map_or(30.0, |r| r.as_f64());
    let options = RenderFrameOptions {
        fps,
        ..RenderFrameOptions::default()
    };
    let mut compositor = media.compositor(doc)?;
    let mut renderer =
        CompositorFrameRenderer::new(&mut compositor, doc, scene.id.clone(), options, Some(media));
    // A cut in the footage, or a change of the top full-frame plate in one frame: a moment
    // within SEAM_MERGE of a plate cut is that cut's seam.
    let seam_of = |moment: &Moment| -> Option<f64> {
        if let Some(near) = plate_cuts
            .iter()
            .find(|t| (*t - moment.time).abs() <= SEAM_MERGE + 1e-6)
        {
            return Some(sec(*near));
        }
        moment.kinds.contains(&"cut").then_some(moment.time)
    };
    let (seam_w, seam_h, _) = tile_size(scene.width, scene.height, SEAM_EDGE);
    let seam_tokens = |count: usize| {
        if count == 0 {
            0
        } else {
            let columns = SEAM_OFFSETS.len() as u32;
            image_tokens(columns * (seam_w + 4) - 4, count as u32 * (seam_h + 4) - 4)
        }
    };
    let mut picked: Vec<Picked> = Vec::new();
    let mut same: Vec<(Moment, usize)> = Vec::new();
    let mut previous: Option<usize> = None;
    for (moment, notes) in fresh.into_iter().zip(notes) {
        let full = sizes.get(&moment.key).copied().unwrap_or(true);
        let edge = if full {
            REVIEW_FULL_EDGE
        } else {
            REVIEW_COMPACT_EDGE
        };
        let frame =
            render_single_frame(&mut renderer, moment.time, scene.width, scene.height, edge)?;
        let (thumb, _) = build_review_thumb(&frame)?;
        // Nothing new to see: the same picture (and no other findings) as the frame before it.
        if let Some(before) = previous
            && notes.iter().all(|n| picked[before].notes.contains(n))
            && near_duplicate(&thumb, &picked[before].thumb, full)
        {
            same.push((moment, before));
            continue;
        }
        let notes_of = |want: bool| -> Vec<usize> {
            let mut list: Vec<usize> = picked
                .iter()
                .filter(|p| p.full == want)
                .map(|p| p.notes.len())
                .collect();
            if want == full {
                list.push(notes.len());
            }
            list
        };
        let (full_notes, compact_notes) = (notes_of(true), notes_of(false));
        let mut cuts: Vec<f64> = picked.iter().filter_map(|p| seam_of(&p.moment)).collect();
        cuts.extend(seam_of(&moment));
        cuts.sort_by(f64::total_cmp);
        cuts.dedup();
        let cost = page_tokens(scene, REVIEW_FULL_EDGE, &full_notes)
            + page_tokens(scene, REVIEW_COMPACT_EDGE, &compact_notes)
            + seam_tokens(cuts.len());
        let rows = if full { FULL_ROWS } else { COMPACT_ROWS };
        let this_size = if full {
            full_notes.len()
        } else {
            compact_notes.len()
        };
        if !picked.is_empty()
            && (cost > REVIEW_IMAGE_BUDGET || this_size > per_page(scene, edge, rows))
        {
            break;
        }
        previous = Some(picked.len());
        picked.push(Picked {
            moment,
            full,
            notes,
            frame,
            thumb,
            n: 0,
        });
    }
    // Numbers in time order across both pages, so the agent reads the video in sequence.
    let mut order: Vec<usize> = (0..picked.len()).collect();
    order.sort_by(|a, b| picked[*a].moment.time.total_cmp(&picked[*b].moment.time));
    for (n, index) in order.iter().enumerate() {
        picked[*index].n = n + 1;
    }
    let same = same.into_iter().map(|(m, of)| (m, picked[of].n)).collect();
    // One seam a cut: moments within SEAM_MERGE of the same cut share it.
    let last = (scene.duration - 1.0 / fps.max(1.0)).max(0.0);
    let mut seams = Vec::new();
    let mut seam_times: Vec<f64> = Vec::new();
    for index in order {
        let Some(time) = seam_of(&picked[index].moment) else {
            continue;
        };
        if seam_times.contains(&time) {
            continue;
        }
        seam_times.push(time);
        for offset in SEAM_OFFSETS {
            let at = sec((time + offset).clamp(0.0, last));
            let frame =
                render_single_frame(&mut renderer, at, scene.width, scene.height, SEAM_EDGE)?;
            seams.push((picked[index].n, frame));
        }
    }
    drop(renderer);
    let missing = media.problems();
    Ok(Drawn {
        picked,
        same,
        seams,
        missing,
    })
}

/// The review gate's words for a final render of `scene`, or None when it may go: every moment
/// was seen as it is now, the scene is short, the render is a still or cut short, or the scene
/// has a waive_check {code:"review"}. The final render folds them into its open notes.
pub(crate) fn review_open(
    svc: &AgentService,
    state: &AgentState,
    doc: &Document,
    scene: &Scene,
    codes: &AgentCodes,
    (still, duration): (bool, Option<f64>),
) -> Option<String> {
    if still || scene.duration < REVIEW_SKIP_UNDER {
        return None;
    }
    if duration.is_some_and(|d| d < scene.duration - 0.01) {
        return None;
    }
    let waived = doc
        .check_waivers
        .iter()
        .flatten()
        .any(|w| w.code == REVIEW_WAIVER && (w.target == "*" || w.target == scene.id));
    if waived {
        return None;
    }
    // The fonts as look review loads them, so a moment's key is the same in both.
    let mut fonts = FontRegistry::with_bundled();
    StageMedia::new(svc.media()).register_fonts(&mut fonts, doc);
    let (_, moments) = scene_moments(svc, doc, scene, codes, (0.0, scene.duration), &fonts);
    let seen = seen_keys(state, &scene.id);
    let missed: Vec<&Moment> = moments.iter().filter(|m| !seen.contains(&m.key)).collect();
    if missed.is_empty() {
        return None;
    }
    let listed: Vec<String> = missed.iter().take(3).map(|m| m.words()).collect();
    let more = if missed.len() > 3 { ", \u{2026}" } else { "" };
    Some(format!(
        "{} of {} in {} not reviewed as they are now ({}{more}). look {{mode:\"review\"}} shows them (risky ones at full size); then render again.",
        missed.len(),
        plural(moments.len(), "moment"),
        ref_name(&scene.id, codes),
        listed.join(", ")
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn review_moments_merge_close_events_fill_quiet_stretches_and_key_the_picture() {
        let mut scene = kino_schema::create_scene_with_id("s");
        scene.duration = 12.0;
        let mut title = kino_schema::create_layer_with_id(LayerType::Text, "title");
        title.text = "Hello there".into();
        let fade = json!({ "kind": "in", "id": "a1", "name": "in", "start": 1.0,
            "duration": 0.5, "easing": "linear", "from": { "opacity": 0 }, "to": { "opacity": 1 } });
        title.animations = vec![serde_json::from_value(fade).expect("an in animation")];
        scene.layers = vec![title];
        let (still, whole) = (DrawnPace::default(), [(0.0, 12.0)]);
        let moments = review_events(&scene, &whole, 30.0, (0.0, 12.0), &still, |id| id.into());
        // The same moment is movement when a program draws it there.
        let drawing = DrawnPace {
            changed: vec![(4.5, 5.4, 0.34), (5.4, 6.3, 0.0), (8.1, 9.0, 0.001)],
            ..Default::default()
        };
        let busy = review_events(&scene, &whole, 30.0, whole[0], &drawing, |id| id.into());
        assert_eq!(busy[2].words(), "5.02s drawn movement, 34% changes");
        assert_eq!(busy[3].words(), "8.49s quiet stretch");
        let words: Vec<String> = moments.iter().map(Moment::words).collect();
        assert_eq!(
            words,
            [
                "0s first frame",
                "1.54s text in \"Hello there\"",
                "5.02s quiet stretch",
                "8.49s quiet stretch",
                "11.97s last frame"
            ]
        );
        assert_eq!(moments[1].kinds, ["text"]);
        // The key holds what is on screen: the same each time, new when the title changes.
        let before = frame_signature(&scene, 4.69, "", None);
        assert_eq!(before, frame_signature(&scene, 4.69, "", None));
        let mut changed = scene.clone();
        changed.layers[0].text = "Goodbye".into();
        assert_ne!(frame_signature(&changed, 4.69, "", None), before);
        // A text change counts by the words shown: not before it shows, new words after.
        let change = |words: &str| {
            let mut with = scene.clone();
            let json = json!({ "kind": "change-text", "id": "c1", "name": "change",
                "start": 8.0, "text": words });
            with.layers[0]
                .animations
                .push(serde_json::from_value(json).expect("a text change"));
            with
        };
        let (bye, ciao) = (change("Bye"), change("Ciao"));
        assert_eq!(
            frame_signature(&bye, 4.69, "", None),
            frame_signature(&ciao, 4.69, "", None)
        );
        assert_ne!(
            frame_signature(&bye, 10.0, "", None),
            frame_signature(&ciao, 10.0, "", None)
        );
        let fonts = FontRegistry::with_bundled();
        // An Out effect staggered by lines waits for every wrapped line:
        // 2 lines here, so the new words
        // show at 9.5 s, not 8.5 s as one unwrapped line would.
        let mut wrapped = change("Bye");
        let title = &mut wrapped.layers[0];
        title.width = 150.0;
        title.font_size = 48.0;
        title.text_resize = kino_schema::TextResize::Height;
        if let Some(Animation::ChangeText(swap)) = title.animations.last_mut() {
            swap.out = Some(
                serde_json::from_value(json!({ "preset": "fade-out", "duration": 0.5,
                    "easing": "linear", "unit": "lines", "stagger": 1.0 }))
                .expect("an out effect"),
            );
        }
        let title = &wrapped.layers[0];
        assert_eq!(shown_text_at(title, 9.0, Some(&fonts)), "Hello there");
        assert_eq!(shown_text_at(title, 9.6, Some(&fonts)), "Bye");
        assert_eq!(shown_text_at(title, 9.0, None), "Bye");
        // A font the text cannot be drawn in is part of the key.
        assert_eq!(missing_fonts(&scene, &fonts), "");
        let mut lost = scene.clone();
        lost.layers[0].font_family = "No Such Face".into();
        lost.layers[0].font_weight = 700.0;
        assert_eq!(missing_fonts(&lost, &fonts), "No Such Face/700/normal");
        assert_ne!(
            frame_signature(&scene, 4.69, "No Such Face/700/normal", None),
            before
        );
        let kept = remember_reviewed(&[json!("a"), json!("b")], &["a".into()]);
        assert_eq!(kept, ["b", "a"]);
        assert!(near_duplicate(&[10, 10], &[11, 10], false));
        assert!(!near_duplicate(&[10, 10], &[30, 10], false));
    }

    #[test]
    fn shot_decode_limit_refuses_4k_and_allows_1080p() {
        assert!(exceeds_shot_decode_limit(3840.0, 2160.0));
        assert!(exceeds_shot_decode_limit(2160.0, 3840.0));
        assert!(exceeds_shot_decode_limit(1921.0, 1080.0));
        assert!(!exceeds_shot_decode_limit(1920.0, 1080.0));
        assert!(!exceeds_shot_decode_limit(1080.0, 1920.0));
        assert!(!exceeds_shot_decode_limit(1280.0, 720.0));
    }

    struct TempDir(std::path::PathBuf);
    impl TempDir {
        fn new(label: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("kino-{label}-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).expect("temp dir");
            Self(dir)
        }
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[tokio::test]
    async fn look_review_detects_shots_when_missing_saves_once_and_refuses_4k() {
        let _perf = crate::tests::perf_gate().read().await;
        let dir = TempDir::new("review-shots");
        let svc = AgentService::open(crate::types::ServiceConfig::new(dir.path().to_path_buf()))
            .expect("svc");
        let caller = crate::types::CallerContext::default();

        // 4K clip: refused before any decode and saved as shotsError so it is never decoded.
        let id_4k = format!("{}.mp4", uuid::Uuid::new_v4());
        let path_4k = svc.media().media_path(&id_4k);
        std::fs::create_dir_all(path_4k.parent().expect("media dir")).expect("dir");
        std::fs::write(&path_4k, b"not a real 4k stream").expect("dummy 4k");
        let mut rec_4k = kino_store::MediaRecord {
            id: id_4k.clone(),
            name: Some("big-4k.mp4".to_string()),
            src: Some(format!("/api/media/{id_4k}")),
            mime: Some("video/mp4".to_string()),
            size: Some(20),
            project_id: None,
            used_in_projects: None,
            extra: Default::default(),
        };
        rec_4k.extra.insert("width".into(), json!(3840));
        rec_4k.extra.insert("height".into(), json!(2160));
        rec_4k.extra.insert("duration".into(), json!(4.0));
        svc.media()
            .write_record(&id_4k, &rec_4k)
            .await
            .expect("write 4k");
        let refused = ensure_file_shots(&svc, &format!("/api/media/{id_4k}")).await;
        assert!(refused.cuts.is_none());
        assert!(
            refused
                .reason
                .as_deref()
                .is_some_and(|r| r.contains("no 4K decoding")),
            "expected 4K refusal, got {:?}",
            refused.reason
        );
        let saved_4k = svc
            .media()
            .read_record(&id_4k)
            .expect("read 4k")
            .expect("rec");
        assert!(
            saved_4k
                .extra
                .get("shotsError")
                .and_then(Value::as_str)
                .is_some_and(|s| s.contains("no 4K decoding"))
        );

        // Generate a tiny 2-shot video (1.5s red + 1.5s blue, 320x180, 15fps) with FFmpeg.
        let ffmpeg = FfmpegPipeConfig::default();
        let clip_src = dir.path().join("two-shots.mp4");
        let made = std::process::Command::new(&ffmpeg.ffmpeg_path)
            .args([
                "-hide_banner",
                "-loglevel",
                "error",
                "-y",
                "-f",
                "lavfi",
                "-i",
                "color=c=red:s=320x180:r=15:d=1.5",
                "-f",
                "lavfi",
                "-i",
                "color=c=blue:s=320x180:r=15:d=1.5",
                "-filter_complex",
                "[0:v][1:v]concat=n=2:v=1:a=0[v]",
                "-map",
                "[v]",
                "-c:v",
                "libx264",
                "-pix_fmt",
                "yuv420p",
            ])
            .arg(&clip_src)
            .status();
        let Ok(status) = made else {
            return;
        };
        if !status.success() {
            return;
        }

        let created = svc
            .call(
                crate::types::ToolVerb::Project,
                json!({ "action": "create", "name": "review-shots" }),
                caller.clone(),
            )
            .await
            .expect("create");
        let pid = created.data["project"].as_str().expect("pid").to_string();
        let imported = crate::media_import::import_for_project(
            &svc,
            &clip_src,
            Some("two-shots.mp4"),
            Some(pid.clone()),
        )
        .await
        .expect("import");
        let media_id = imported.record.id.clone();
        let media_src = imported
            .record
            .src
            .clone()
            .unwrap_or_else(|| format!("/api/media/{media_id}"));

        // Strip saved shots to simulate a clip imported before shot detection ran.
        svc.media()
            .update_record(&media_id, |current| {
                let mut next = current.clone();
                next.extra.remove("shots");
                next.extra.remove("holds");
                next.extra.remove("shotsFound");
                next.extra.remove("shotsError");
                Some(next)
            })
            .await
            .expect("strip shots");
        assert!(
            !svc.media()
                .read_record(&media_id)
                .expect("read")
                .expect("rec")
                .extra
                .contains_key("shots")
        );

        // Place the clip in the scene and run `look {mode:"review"}`.
        svc.call(
            crate::types::ToolVerb::Edit,
            json!({
                "project": pid,
                "ops": [
                    { "op": "update_scene", "properties": { "duration": 3.0 } },
                    {
                        "op": "add_layer",
                        "layer": {
                            "type": "video",
                            "name": "Clip",
                            "src": media_src,
                            "x": 0, "y": 0, "width": 1920, "height": 1080,
                            "mediaStart": 0.0, "mediaOffset": 0.0, "mediaDuration": 3.0,
                            "mediaSourceDuration": 3.0, "volume": 0.0
                        }
                    }
                ]
            }),
            caller.clone(),
        )
        .await
        .expect("add clip");

        let reviewed = svc
            .call(
                crate::types::ToolVerb::Look,
                json!({ "project": pid, "mode": "review", "inline": false }),
                caller.clone(),
            )
            .await
            .expect("look review");
        assert!(
            reviewed.text.contains("cut to shot 2"),
            "expected detected cut in review output:\n{}",
            reviewed.text
        );
        // Sidecar record must now hold the saved shots so future looks do not re-run FFmpeg.
        let updated = svc
            .media()
            .read_record(&media_id)
            .expect("read after")
            .expect("record");
        let saved_shots = updated
            .extra
            .get("shots")
            .and_then(Value::as_array)
            .expect("shots persisted on record");
        assert!(
            saved_shots.len() >= 2,
            "expected >=2 shots, got {saved_shots:?}"
        );
        assert!(updated.extra.contains_key("shotsFound"));
    }
}
