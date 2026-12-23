//! Direct user edits on the timeline (Layers, Sound, and Film shots).
//!
//! Each edit produces a new validated `Document`, saves a revision through `ProjectStore`, and
//! records its own undoable turn in `AgentState` so `Cmd+Z` / `Cmd+Shift+Z` and agent reads treat
//! user timeline edits exactly like agent edits.

use std::collections::{BTreeMap, HashMap, HashSet};

use chrono::Utc;
use kino_anim::{effective_media_duration, has_media_play, ordered_visibility_operations};
use kino_ops::{delay_layers, duplicate_scene_in_document, duplicate_selection, split_layer};
use kino_schema::{
    Animation, Board, Document, Layer, LayerType, MAX_TIME, MediaFreeze, VisibilityAnimation,
};
use kino_store::{UpdateProjectOptions, current_turn};
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

use crate::refs::assign_codes;
use crate::{AgentError, AgentService};

/// Which edge of a timeline clip is being trimmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub enum TrimEdge {
    Start,
    End,
}

/// One direct edit performed by the user on the timeline.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub enum TimelineEditOp {
    DeleteLayers {
        scene_index: usize,
        layer_ids: Vec<String>,
    },
    MoveLayers {
        scene_index: usize,
        layer_ids: Vec<String>,
        delta_secs: f64,
    },
    TrimLayer {
        scene_index: usize,
        layer_id: String,
        new_start: f64,
        new_end: f64,
        edge: TrimEdge,
    },
    SplitLayers {
        scene_index: usize,
        layer_ids: Vec<String>,
        at_secs: f64,
    },
    DuplicateLayers {
        scene_index: usize,
        layer_ids: Vec<String>,
    },
    ToggleMuteLayers {
        scene_index: usize,
        layer_ids: Vec<String>,
        muted: bool,
    },
    DeleteShots {
        shot_ids: Vec<String>,
    },
    TrimShot {
        shot_id: String,
        new_duration: f64,
    },
    DuplicateShots {
        shot_ids: Vec<String>,
    },
    ReorderShot {
        shot_id: String,
        target_index: usize,
    },
}

/// Result of applying a direct timeline edit to a `Document`.
#[derive(Clone, Debug, PartialEq)]
pub struct TimelineEditOutcome {
    pub document: Document,
    pub summary: String,
    pub select_layer_ids: Vec<String>,
    pub select_shot_ids: Vec<String>,
}

/// Result of committing a direct timeline edit to the store and undo history.
#[derive(Clone, Debug, PartialEq)]
pub struct CommittedTimelineEdit {
    pub rev: u64,
    pub summary: String,
    pub select_layer_ids: Vec<String>,
    pub select_shot_ids: Vec<String>,
}

const MIN_CLIP_DURATION: f64 = 0.1;
const MIN_SHOT_DURATION: f64 = 0.2;
const MAX_SHOT_DURATION: f64 = 600.0;
const SPLIT_MARGIN: f64 = 0.05;
const EDGE_EPS: f64 = 0.01;
/// How far a clip may run over a cut (a dissolve, a sound's tail) and still belong to its shot.
const CUT_OVERLAP: f64 = 1.0;

fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// Returns a layer's displayed `(start_secs, end_secs)` span inside a scene of length `scene_dur`.
///
/// Media layers (video, audio, GIF) follow `media_start` and effective duration. Other layers
/// follow enabled `Show` / `Hide` visibility operations when present, then fall back to explicit
/// `media_start` / `media_duration`, or the full scene length.
pub fn layer_time_span(layer: &Layer, scene_dur: f64) -> (f64, f64) {
    let scene_len = scene_dur.max(MIN_CLIP_DURATION);
    if has_media_play(layer) {
        let start = layer.media_start.max(0.0);
        let eff = effective_media_duration(layer);
        let dur = if eff.is_finite() && eff > 0.0 {
            eff
        } else if layer.media_duration > 0.0 {
            layer.media_duration
        } else {
            scene_len
        };
        let end = (start + dur).clamp(start + 0.05, scene_len.max(start + 0.05));
        return (start, end);
    }

    let ops = ordered_visibility_operations(&layer.animations);
    if !ops.is_empty() {
        let mut visible = !ops[0].is_show;
        let mut start_opt = if visible { Some(0.0) } else { None };
        let mut end_opt = None;
        for op in ops {
            if op.is_show && !visible {
                if start_opt.is_none() {
                    start_opt = Some(op.start.max(0.0));
                }
                end_opt = None;
                visible = true;
            } else if !op.is_show && visible {
                end_opt = Some(op.start.max(0.0));
                visible = false;
            }
        }
        let start = start_opt.unwrap_or(0.0).min(scene_len);
        let end = end_opt
            .unwrap_or(scene_len)
            .clamp(start + 0.05, scene_len.max(start + 0.05));
        return (start, end);
    }

    let start = layer.media_start.max(0.0);
    let dur = if layer.media_duration > 0.0 {
        layer.media_duration
    } else {
        scene_len
    };
    let end = (start + dur).clamp(start + 0.05, scene_len.max(start + 0.05));
    (start, end)
}

fn visibility_at(start: f64) -> VisibilityAnimation {
    VisibilityAnimation {
        id: Uuid::new_v4().to_string(),
        name: String::new(),
        start,
        enabled: Some(true),
        extra: BTreeMap::new(),
    }
}

fn show_at(start: f64) -> Animation {
    let mut show = visibility_at(start);
    show.id = format!("show-{}", show.id);
    show.name = "Show".to_string();
    Animation::Show(show)
}

fn hide_at(start: f64) -> Animation {
    let mut hide = visibility_at(start);
    hide.id = format!("hide-{}", hide.id);
    hide.name = "Hide".to_string();
    Animation::Hide(hide)
}

/// Updates a non-media layer's displayed timing bar AND its `Show` / `Hide` visibility operations
/// so rendering hides the layer outside `[start, end]`.
pub fn set_non_media_span(layer: &mut Layer, start: f64, end: f64, scene_dur: f64) {
    let start = round3(start.max(0.0));
    let end = round3(end.max(start + MIN_CLIP_DURATION));
    layer.media_start = start;
    layer.media_duration = round3(end - start);

    layer
        .animations
        .retain(|a| !matches!(a, Animation::Show(_) | Animation::Hide(_)));

    if start > EDGE_EPS {
        layer.animations.push(show_at(start));
    }
    if end < scene_dur - EDGE_EPS {
        layer.animations.push(hide_at(end));
    }
}

/// Collects `seed_ids` plus every descendant whose `parent_id` chains into them.
fn collect_with_descendants(layers: &[Layer], seed_ids: &[String]) -> HashSet<String> {
    let mut drop: HashSet<String> = seed_ids.iter().cloned().collect();
    loop {
        let before = drop.len();
        for layer in layers {
            if let Some(pid) = &layer.parent_id
                && drop.contains(pid)
            {
                drop.insert(layer.id.clone());
            }
        }
        if drop.len() == before {
            break;
        }
    }
    drop
}

/// Moves `ids` in time by `delta` seconds, with everything on them that has a time.
fn shift_layers(mut doc: Document, scene_id: &str, ids: &HashSet<String>, delta: f64) -> Document {
    let Some(index) = doc.scenes.iter().position(|s| s.id == scene_id) else {
        return doc;
    };
    // `delay_layers` stops Show and Hide points at the scene's end, but the callers change the
    // scene's length together with this move.
    let length = std::mem::replace(&mut doc.scenes[index].duration, f64::INFINITY);
    let mut next = delay_layers(&doc, scene_id, ids, delta);
    let scene = &mut next.scenes[index];
    scene.duration = length;
    for layer in &mut scene.layers {
        // `delay_layers` moved the Play range of media; other layers keep their bar here.
        let has_bar = layer.media_duration > 0.0 || layer.media_start > 0.0;
        if ids.contains(&layer.id) && !has_media_play(layer) && has_bar {
            layer.media_start = round3((layer.media_start + delta).max(0.0));
        }
    }
    next
}

/// When each storyboard shot plays: one after the other, from 0 s.
fn shot_spans(board: &Board) -> Vec<(f64, f64)> {
    let mut cursor = 0.0_f64;
    let next = |shot: &kino_schema::BoardShot| {
        let start = cursor;
        cursor += shot.dur.max(MIN_SHOT_DURATION);
        (start, cursor)
    };
    board.shots.iter().map(next).collect()
}

/// The shot a layer with this time span belongs to. None when it runs over several shots (music,
/// captions, a title over a cut) or lies outside the storyboard. A clip that runs a little over
/// a cut still belongs to its shot.
fn shot_of((start, end): (f64, f64), shots: &[(f64, f64)]) -> Option<usize> {
    let middle = (start + end) / 2.0;
    let home = shots
        .iter()
        .position(|&(from, to)| middle >= from && middle < to)?;
    let (from, to) = shots[home];
    let over = CUT_OVERLAP.min((end - start) / 3.0) + EDGE_EPS;
    let covers_another = shots
        .iter()
        .enumerate()
        .any(|(i, &(from, to))| i != home && start <= from + EDGE_EPS && end >= to - EDGE_EPS);
    (start >= from - over && end <= to + over && !covers_another).then_some(home)
}

/// The second a layer counts from when shots before it change: the start of its shot, else its
/// own start.
fn counts_from(span: (f64, f64), shots: &[(f64, f64)]) -> f64 {
    shot_of(span, shots).map_or(span.0, |home| shots[home].0)
}

/// How a shot edit moves a layer.
#[derive(Clone, Copy)]
struct ShotMove {
    /// The seconds it moves.
    by: f64,
    /// Before the move, the seconds in which a clip may hold its first and last frame
    /// (`mediaFreeze`). It keeps to them only where new neighbors would be covered by it.
    hold: (f64, f64),
}

impl ShotMove {
    /// The shots keep their order, so a held frame goes on as far as it did.
    fn in_order(by: f64) -> Self {
        let hold = (f64::NEG_INFINITY, f64::INFINITY);
        Self { by, hold }
    }
}

/// Every shot edit (delete, trim, duplicate, reorder) moves the video here, so the storyboard and
/// the picture cannot part. `move_of` gives, for a layer's id and time span, how it moves
/// (None: it is left alone). A grouped layer goes where its group goes. The first scene, which the
/// storyboard describes, becomes `duration` seconds long.
fn move_layers_with_shots(
    doc: &mut Document,
    duration: f64,
    move_of: impl Fn(&str, (f64, f64)) -> Option<ShotMove>,
) {
    let Some(scene) = doc.scenes.first() else {
        return;
    };
    let scene_id = scene.id.clone();
    let length = scene.duration.max(MIN_CLIP_DURATION);
    let mut spans: HashMap<String, ((f64, f64), ShotMove)> = HashMap::new();
    let mut own: HashMap<&str, f64> = HashMap::new();
    let mut parents: HashMap<&str, &str> = HashMap::new();
    for layer in &scene.layers {
        let span = layer_time_span(layer, length);
        if let Some(how) = move_of(&layer.id, span) {
            own.insert(&layer.id, how.by);
            spans.insert(layer.id.clone(), (span, how));
        }
        if let Some(parent) = &layer.parent_id {
            parents.insert(&layer.id, parent);
        }
    }

    let mut groups: BTreeMap<i64, HashSet<String>> = BTreeMap::new();
    for layer in &scene.layers {
        let mut shift = own.get(layer.id.as_str());
        let mut above = parents.get(layer.id.as_str());
        for _ in 0..scene.layers.len() {
            let Some(parent) = above else {
                break;
            };
            if let Some(theirs) = own.get(parent) {
                shift = Some(theirs);
                // The group's own Show and Hide keep it inside its shot.
                spans.remove(&layer.id);
            }
            above = parents.get(parent);
        }
        if let Some(shift) = shift {
            let ms = (shift * 1000.0).round() as i64;
            groups.entry(ms).or_default().insert(layer.id.clone());
        }
    }

    for (ms, ids) in &groups {
        let shift = *ms as f64 / 1000.0;
        if *ms != 0 {
            *doc = shift_layers(doc.clone(), &scene_id, ids, shift);
        }
        for layer in &mut doc.scenes[0].layers {
            if let Some(&(span, how)) = spans.get(&layer.id).filter(|_| ids.contains(&layer.id)) {
                let moved = |(from, to): (f64, f64)| (from + shift, to + shift);
                keep_to_span(layer, moved(span), moved(how.hold), duration);
            }
        }
    }
    doc.scenes[0].duration = duration;
}

/// Keeps a moved layer inside `[start, end]`. A layer needs no Show when it starts with the video
/// and no Hide when it ends with it, so one that moves away from there gets them. For a clip the
/// span is when it plays: a frame it holds before or after that stays on screen inside `hold`.
fn keep_to_span(layer: &mut Layer, (start, end): (f64, f64), hold: (f64, f64), scene_dur: f64) {
    let (mut show, mut hide) = (start, end);
    if has_media_play(layer) {
        let speed = layer.media_speed.unwrap_or(1.0).abs().max(0.05);
        if start < 0.0 {
            // The part that would play before the video starts is cut off.
            layer.media_offset = round3(layer.media_offset - start * speed);
            if layer.media_duration > 0.0 {
                layer.media_duration = round3(end.max(MIN_CLIP_DURATION));
            }
        }
        let shown = end - start.max(0.0);
        if end < scene_dur - EDGE_EPS && effective_media_duration(layer) > shown + EDGE_EPS {
            layer.media_duration = round3(shown);
        }
        if layer.layer_type == LayerType::Audio {
            return;
        }
        // A clip is only on screen while it plays, so only a held frame needs a Show or a Hide.
        let (first, last) = match layer.media_freeze {
            MediaFreeze::None => return,
            MediaFreeze::First => (true, false),
            MediaFreeze::Last => (false, true),
            MediaFreeze::Both => (true, true),
        };
        show = if first { start.min(hold.0) } else { 0.0 };
        hide = if last { end.max(hold.1) } else { scene_dur };
    }
    let ops = ordered_visibility_operations(&layer.animations);
    if show > EDGE_EPS && ops.first().is_none_or(|op| !op.is_show) {
        layer.animations.push(show_at(round3(show)));
    }
    if hide < scene_dur - EDGE_EPS && ops.last().is_none_or(|op| op.is_show) {
        layer.animations.push(hide_at(round3(hide)));
    }
}

/// Recomputes `board.shots[i].cue` sequentially from `0.0` using each shot's duration.
fn recompute_board_cues(doc: &mut Document) {
    if let Some(board) = &mut doc.board {
        let mut cursor = 0.0_f64;
        for shot in &mut board.shots {
            shot.cue = round3(cursor);
            shot.dur = round3(shot.dur.max(MIN_SHOT_DURATION));
            cursor += shot.dur;
        }
    }
}

/// Pure document mutation for every direct timeline edit action.
pub fn apply_timeline_edit(
    doc: &Document,
    op: &TimelineEditOp,
) -> Result<TimelineEditOutcome, String> {
    match op {
        TimelineEditOp::DeleteLayers {
            scene_index,
            layer_ids,
        } => {
            if layer_ids.is_empty() {
                return Err("No clips selected to delete.".to_string());
            }
            let mut next = doc.clone();
            let scene = next
                .scenes
                .get_mut(*scene_index)
                .ok_or_else(|| "Scene not found.".to_string())?;
            let drop = collect_with_descendants(&scene.layers, layer_ids);
            let before = scene.layers.len();
            scene.layers.retain(|l| !drop.contains(&l.id));
            let removed = before.saturating_sub(scene.layers.len());
            if removed == 0 {
                return Err("Selected clips were not found.".to_string());
            }
            let summary = if removed == 1 {
                "Deleted 1 clip.".to_string()
            } else {
                format!("Deleted {removed} clips.")
            };
            Ok(TimelineEditOutcome {
                document: next,
                summary,
                select_layer_ids: Vec::new(),
                select_shot_ids: Vec::new(),
            })
        }

        TimelineEditOp::MoveLayers {
            scene_index,
            layer_ids,
            delta_secs,
        } => {
            if layer_ids.is_empty() || !delta_secs.is_finite() {
                return Err("No clips selected to move.".to_string());
            }
            let scene = doc
                .scenes
                .get(*scene_index)
                .ok_or_else(|| "Scene not found.".to_string())?;
            let scene_id = scene.id.clone();
            let scene_dur = scene.duration.max(MIN_CLIP_DURATION);
            let selected: HashSet<String> = layer_ids.iter().cloned().collect();
            let mut min_start = f64::INFINITY;
            for layer in &scene.layers {
                if selected.contains(&layer.id) {
                    let (s, _) = layer_time_span(layer, scene_dur);
                    min_start = min_start.min(s);
                }
            }
            if !min_start.is_finite() {
                return Err("Selected clips were not found.".to_string());
            }
            let actual_delta = round3(delta_secs.max(-min_start));
            if actual_delta.abs() < 1e-4 {
                return Ok(TimelineEditOutcome {
                    document: doc.clone(),
                    summary: "No change.".to_string(),
                    select_layer_ids: layer_ids.clone(),
                    select_shot_ids: Vec::new(),
                });
            }

            let mut next = shift_layers(doc.clone(), &scene_id, &selected, actual_delta);
            let scene_mut = next
                .scenes
                .get_mut(*scene_index)
                .ok_or_else(|| "Scene not found.".to_string())?;
            let mut max_end = scene_mut.duration;
            for layer in &mut scene_mut.layers {
                if !selected.contains(&layer.id) {
                    continue;
                }
                if has_media_play(layer) {
                    let eff = effective_media_duration(layer);
                    if eff.is_finite() {
                        max_end = max_end.max(layer.media_start + eff);
                    }
                } else {
                    let (orig_s, orig_e) = layer_time_span(
                        scene.layers.iter().find(|l| l.id == layer.id).unwrap(),
                        scene_dur,
                    );
                    let ns = (orig_s + actual_delta).max(0.0);
                    let ne = (orig_e + actual_delta).max(ns + MIN_CLIP_DURATION);
                    // Only overwrite Show/Hide if the layer was not spanning the entire scene
                    // before moving, or if it already had explicit timing.
                    let had_explicit = !ordered_visibility_operations(&layer.animations).is_empty()
                        || layer.media_duration > 0.0
                        || layer.media_start > EDGE_EPS;
                    if had_explicit {
                        set_non_media_span(layer, ns, ne, scene_dur.max(ne));
                    } else {
                        layer.media_start = round3(ns);
                        layer.media_duration = round3(ne - ns);
                    }
                    max_end = max_end.max(ne);
                }
            }
            if max_end > scene_mut.duration {
                scene_mut.duration = round3(max_end.min(MAX_TIME));
            }
            let count = selected.len();
            let summary = if count == 1 {
                "Moved clip.".to_string()
            } else {
                format!("Moved {count} clips.")
            };
            Ok(TimelineEditOutcome {
                document: next,
                summary,
                select_layer_ids: layer_ids.clone(),
                select_shot_ids: Vec::new(),
            })
        }

        TimelineEditOp::TrimLayer {
            scene_index,
            layer_id,
            new_start,
            new_end,
            edge,
        } => {
            if !new_start.is_finite() || !new_end.is_finite() {
                return Err("Invalid clip trim range.".to_string());
            }
            let mut next = doc.clone();
            let scene = next
                .scenes
                .get_mut(*scene_index)
                .ok_or_else(|| "Scene not found.".to_string())?;
            let scene_dur = scene.duration.max(MIN_CLIP_DURATION);
            let layer = scene
                .layers
                .iter_mut()
                .find(|l| l.id == *layer_id)
                .ok_or_else(|| "Clip not found.".to_string())?;

            let (old_start, old_end) = layer_time_span(layer, scene_dur);
            if has_media_play(layer) {
                let speed = layer.media_speed.unwrap_or(1.0).abs().max(0.05);
                match edge {
                    TrimEdge::Start => {
                        let clamped_end = old_end.max(MIN_CLIP_DURATION);
                        let mut desired_start =
                            new_start.clamp(0.0, (clamped_end - MIN_CLIP_DURATION).max(0.0));
                        let mut shift = desired_start - old_start;
                        let mut next_offset = layer.media_offset + shift * speed;
                        if next_offset < 0.0 {
                            let max_pull_back = layer.media_offset / speed;
                            desired_start = (old_start - max_pull_back).max(0.0);
                            shift = desired_start - old_start;
                            next_offset = (layer.media_offset + shift * speed).max(0.0);
                        }
                        layer.media_start = round3(desired_start);
                        layer.media_offset = round3(next_offset);
                        layer.media_duration =
                            round3((clamped_end - desired_start).max(MIN_CLIP_DURATION));
                    }
                    TrimEdge::End => {
                        let mut desired_dur = (new_end - old_start).max(MIN_CLIP_DURATION);
                        if layer.media_source_duration > 0.0
                            && layer.media_freeze == MediaFreeze::None
                        {
                            let remaining_source =
                                (layer.media_source_duration - layer.media_offset).max(0.0);
                            if remaining_source > 0.0 {
                                let max_dur = (remaining_source / speed).max(MIN_CLIP_DURATION);
                                desired_dur = desired_dur.min(max_dur);
                            }
                        }
                        layer.media_start = round3(old_start);
                        layer.media_duration = round3(desired_dur);
                        let end = layer.media_start + layer.media_duration;
                        if end > scene.duration {
                            scene.duration = round3(end.min(MAX_TIME));
                        }
                    }
                }
            } else {
                let s = new_start.max(0.0);
                let e = new_end.max(s + MIN_CLIP_DURATION);
                let final_scene_dur = scene_dur.max(e);
                set_non_media_span(layer, s, e, final_scene_dur);
                if e > scene.duration {
                    scene.duration = round3(e.min(MAX_TIME));
                }
            }
            Ok(TimelineEditOutcome {
                document: next,
                summary: "Trimmed clip.".to_string(),
                select_layer_ids: vec![layer_id.clone()],
                select_shot_ids: Vec::new(),
            })
        }

        TimelineEditOp::SplitLayers {
            scene_index,
            layer_ids,
            at_secs,
        } => {
            if !at_secs.is_finite() {
                return Err("Invalid playhead position.".to_string());
            }
            let scene = doc
                .scenes
                .get(*scene_index)
                .ok_or_else(|| "Scene not found.".to_string())?;
            let scene_id = scene.id.clone();
            let scene_dur = scene.duration.max(MIN_CLIP_DURATION);
            let candidates: Vec<(String, f64, f64, bool)> = scene
                .layers
                .iter()
                .filter(|l| layer_ids.contains(&l.id))
                .filter_map(|l| {
                    let (s, e) = layer_time_span(l, scene_dur);
                    if *at_secs > s + SPLIT_MARGIN && *at_secs < e - SPLIT_MARGIN {
                        Some((l.id.clone(), s, e, has_media_play(l)))
                    } else {
                        None
                    }
                })
                .collect();
            if candidates.is_empty() {
                return Err("Move the playhead inside a selected clip to split it.".to_string());
            }

            let mut working = doc.clone();
            let mut created_ids = Vec::new();
            for (id, start, end, is_media) in candidates {
                if is_media {
                    let res = split_layer(&working, &scene_id, &id, *at_secs, None, None, None)
                        .map_err(|e| e.to_string())?;
                    working = res.document;
                    created_ids.push(res.copy_id);
                } else {
                    let copied = duplicate_selection(
                        &working,
                        &scene_id,
                        std::slice::from_ref(&id),
                        0.0,
                        0.0,
                        None,
                        None,
                        None,
                    )
                    .map_err(|e| e.to_string())?;
                    let copy_id = copied.root_ids[0].clone();
                    working = copied.document;
                    if let Some(sc) = working.scenes.get_mut(*scene_index) {
                        let dur = sc.duration.max(MIN_CLIP_DURATION);
                        if let Some(first) = sc.layers.iter_mut().find(|l| l.id == id) {
                            set_non_media_span(first, start, *at_secs, dur);
                        }
                        if let Some(second) = sc.layers.iter_mut().find(|l| l.id == copy_id) {
                            set_non_media_span(second, *at_secs, end, dur);
                        }
                    }
                    created_ids.push(copy_id);
                }
            }
            let n = created_ids.len();
            let summary = if n == 1 {
                "Split clip.".to_string()
            } else {
                format!("Split {n} clips.")
            };
            Ok(TimelineEditOutcome {
                document: working,
                summary,
                select_layer_ids: created_ids,
                select_shot_ids: Vec::new(),
            })
        }

        TimelineEditOp::DuplicateLayers {
            scene_index,
            layer_ids,
        } => {
            if layer_ids.is_empty() {
                return Err("No clips selected to duplicate.".to_string());
            }
            let scene = doc
                .scenes
                .get(*scene_index)
                .ok_or_else(|| "Scene not found.".to_string())?;
            let scene_id = scene.id.clone();
            let copied = duplicate_selection(doc, &scene_id, layer_ids, 0.0, 0.0, None, None, None)
                .map_err(|e| e.to_string())?;
            let count = copied.root_ids.len();
            let summary = if count == 1 {
                "Duplicated clip.".to_string()
            } else {
                format!("Duplicated {count} clips.")
            };
            Ok(TimelineEditOutcome {
                document: copied.document,
                summary,
                select_layer_ids: copied.root_ids,
                select_shot_ids: Vec::new(),
            })
        }

        TimelineEditOp::ToggleMuteLayers {
            scene_index,
            layer_ids,
            muted,
        } => {
            if layer_ids.is_empty() {
                return Err("No clips selected.".to_string());
            }
            let mut next = doc.clone();
            let scene = next
                .scenes
                .get_mut(*scene_index)
                .ok_or_else(|| "Scene not found.".to_string())?;
            let selected: HashSet<&String> = layer_ids.iter().collect();
            let mut changed = 0usize;
            for layer in &mut scene.layers {
                if selected.contains(&layer.id) {
                    layer.visible = !muted;
                    changed += 1;
                }
            }
            if changed == 0 {
                return Err("Selected clips were not found.".to_string());
            }
            let summary = match (muted, changed) {
                (true, 1) => "Muted/hidden 1 clip.".to_string(),
                (true, n) => format!("Muted/hidden {n} clips."),
                (false, 1) => "Restored 1 clip.".to_string(),
                (false, n) => format!("Restored {n} clips."),
            };
            Ok(TimelineEditOutcome {
                document: next,
                summary,
                select_layer_ids: layer_ids.clone(),
                select_shot_ids: Vec::new(),
            })
        }

        TimelineEditOp::DeleteShots { shot_ids } => {
            if shot_ids.is_empty() {
                return Err("No shots selected to delete.".to_string());
            }
            let mut next = doc.clone();
            let drop: HashSet<&String> = shot_ids.iter().collect();
            if let Some(board) = &next.board {
                if board.shots.iter().all(|s| drop.contains(&s.id)) {
                    return Err("Cannot delete the last shot.".to_string());
                }
                let shots = shot_spans(board);
                let gone: Vec<bool> = board.shots.iter().map(|s| drop.contains(&s.id)).collect();
                if !gone.contains(&true) {
                    return Err("Selected shots were not found.".to_string());
                }
                if let Some(board_mut) = &mut next.board {
                    board_mut.shots.retain(|s| !drop.contains(&s.id));
                }
                recompute_board_cues(&mut next);
                // The seconds taken out up to a time.
                let removed_before = |time: f64| -> f64 {
                    let spans = shots.iter().zip(&gone);
                    spans
                        .filter(|((_, to), gone)| **gone && *to <= time + EDGE_EPS)
                        .map(|((from, to), _)| to - from)
                        .sum()
                };
                if let Some(scene) = next.scenes.first_mut() {
                    let length = scene.duration.max(MIN_CLIP_DURATION);
                    let inside: Vec<String> = scene
                        .layers
                        .iter()
                        .filter(|l| {
                            shot_of(layer_time_span(l, length), &shots).is_some_and(|i| gone[i])
                        })
                        .map(|l| l.id.clone())
                        .collect();
                    let drop_layers = collect_with_descendants(&scene.layers, &inside);
                    scene.layers.retain(|l| !drop_layers.contains(&l.id));
                    let left = scene.duration - removed_before(f64::INFINITY);
                    move_layers_with_shots(
                        &mut next,
                        round3(left.max(MIN_SHOT_DURATION)),
                        |_, span| {
                            let earlier = removed_before(counts_from(span, &shots));
                            (earlier > 0.0).then_some(ShotMove::in_order(-earlier))
                        },
                    );
                }
                let n = shot_ids.len();
                let summary = if n == 1 {
                    "Deleted 1 shot.".to_string()
                } else {
                    format!("Deleted {n} shots.")
                };
                Ok(TimelineEditOutcome {
                    document: next,
                    summary,
                    select_layer_ids: Vec::new(),
                    select_shot_ids: Vec::new(),
                })
            } else {
                if next.scenes.iter().all(|s| drop.contains(&s.id)) {
                    return Err("Cannot delete the last scene.".to_string());
                }
                let before = next.scenes.len();
                next.scenes.retain(|s| !drop.contains(&s.id));
                let removed = before.saturating_sub(next.scenes.len());
                if removed == 0 {
                    return Err("Selected scenes were not found.".to_string());
                }
                let summary = if removed == 1 {
                    "Deleted 1 scene.".to_string()
                } else {
                    format!("Deleted {removed} scenes.")
                };
                Ok(TimelineEditOutcome {
                    document: next,
                    summary,
                    select_layer_ids: Vec::new(),
                    select_shot_ids: Vec::new(),
                })
            }
        }

        TimelineEditOp::TrimShot {
            shot_id,
            new_duration,
        } => {
            if !new_duration.is_finite() {
                return Err("Invalid shot duration.".to_string());
            }
            let clamped = round3(new_duration.clamp(MIN_SHOT_DURATION, MAX_SHOT_DURATION));
            let mut next = doc.clone();
            if let Some(board) = &mut next.board {
                let shots = shot_spans(board);
                let index = board
                    .shots
                    .iter()
                    .position(|s| s.id == *shot_id)
                    .ok_or_else(|| "Shot not found.".to_string())?;
                board.shots[index].dur = clamped;
                recompute_board_cues(&mut next);
                let (start, old_end) = shots[index];
                let delta = round3(clamped - (old_end - start));
                if let Some(length) = next.scenes.first().map(|s| s.duration) {
                    let length = round3((length + delta).clamp(MIN_SHOT_DURATION, MAX_TIME));
                    move_layers_with_shots(&mut next, length, |_, span| {
                        (counts_from(span, &shots) >= old_end - EDGE_EPS)
                            .then_some(ShotMove::in_order(delta))
                    });
                }
                Ok(TimelineEditOutcome {
                    document: next,
                    summary: "Trimmed shot.".to_string(),
                    select_layer_ids: Vec::new(),
                    select_shot_ids: vec![shot_id.clone()],
                })
            } else {
                let scene = next
                    .scenes
                    .iter_mut()
                    .find(|s| s.id == *shot_id)
                    .ok_or_else(|| "Scene not found.".to_string())?;
                scene.duration = clamped;
                Ok(TimelineEditOutcome {
                    document: next,
                    summary: "Trimmed scene.".to_string(),
                    select_layer_ids: Vec::new(),
                    select_shot_ids: vec![shot_id.clone()],
                })
            }
        }

        TimelineEditOp::DuplicateShots { shot_ids } => {
            if shot_ids.is_empty() {
                return Err("No shots selected to duplicate.".to_string());
            }
            let mut next = doc.clone();
            if next.board.is_some() {
                let mut created = Vec::new();
                // Process from back to front so insertion indices remain valid.
                let indices: Vec<usize> = next
                    .board
                    .as_ref()
                    .unwrap()
                    .shots
                    .iter()
                    .enumerate()
                    .filter(|(_, s)| shot_ids.contains(&s.id))
                    .map(|(i, _)| i)
                    .collect();
                if indices.is_empty() {
                    return Err("Selected shots were not found.".to_string());
                }
                for idx in indices.into_iter().rev() {
                    let board = next.board.as_ref().unwrap();
                    let shots = shot_spans(board);
                    let mut shot_copy = board.shots[idx].clone();
                    shot_copy.id = format!("shot-{}", Uuid::new_v4());
                    let new_id = shot_copy.id.clone();
                    let (start, end) = shots[idx];
                    let dur = end - start;
                    if let Some(scene) = next.scenes.first() {
                        let sid = scene.id.clone();
                        let length = scene.duration.max(MIN_CLIP_DURATION);
                        let new_length = round3((scene.duration + dur).min(MAX_TIME));
                        let inside: Vec<String> = scene
                            .layers
                            .iter()
                            .filter(|l| shot_of(layer_time_span(l, length), &shots) == Some(idx))
                            .map(|l| l.id.clone())
                            .collect();
                        let mut copies = HashSet::new();
                        if !inside.is_empty() {
                            let dup = duplicate_selection(
                                &next, &sid, &inside, 0.0, 0.0, None, None, None,
                            )
                            .map_err(|e| e.to_string())?;
                            next = dup.document;
                            copies =
                                collect_with_descendants(&next.scenes[0].layers, &dup.root_ids);
                        }
                        move_layers_with_shots(&mut next, new_length, |id, span| {
                            if copies.contains(id) {
                                // Copies lie above the shots around them.
                                let hold = (start, end);
                                Some(ShotMove { by: dur, hold })
                            } else if counts_from(span, &shots) >= end - EDGE_EPS {
                                Some(ShotMove::in_order(dur))
                            } else {
                                (shot_of(span, &shots) == Some(idx))
                                    .then_some(ShotMove::in_order(0.0))
                            }
                        });
                    }
                    if let Some(board) = &mut next.board {
                        board.shots.insert(idx + 1, shot_copy);
                    }
                    created.push(new_id);
                }
                created.reverse();
                recompute_board_cues(&mut next);
                let n = created.len();
                let summary = if n == 1 {
                    "Duplicated shot.".to_string()
                } else {
                    format!("Duplicated {n} shots.")
                };
                Ok(TimelineEditOutcome {
                    document: next,
                    summary,
                    select_layer_ids: Vec::new(),
                    select_shot_ids: created,
                })
            } else {
                let mut created = Vec::new();
                for sid in shot_ids {
                    let res = duplicate_scene_in_document(&next, sid).map_err(|e| e.to_string())?;
                    next = res.document;
                    created.push(res.scene_id);
                }
                let n = created.len();
                let summary = if n == 1 {
                    "Duplicated scene.".to_string()
                } else {
                    format!("Duplicated {n} scenes.")
                };
                Ok(TimelineEditOutcome {
                    document: next,
                    summary,
                    select_layer_ids: Vec::new(),
                    select_shot_ids: created,
                })
            }
        }

        TimelineEditOp::ReorderShot {
            shot_id,
            target_index,
        } => {
            let mut next = doc.clone();
            if let Some(board) = &mut next.board {
                let from = board
                    .shots
                    .iter()
                    .position(|s| s.id == *shot_id)
                    .ok_or_else(|| "Shot not found.".to_string())?;
                let to = (*target_index).min(board.shots.len().saturating_sub(1));
                if from == to {
                    return Ok(TimelineEditOutcome {
                        document: next,
                        summary: "No change.".to_string(),
                        select_layer_ids: Vec::new(),
                        select_shot_ids: vec![shot_id.clone()],
                    });
                }
                let before = shot_spans(board);
                let mut order: Vec<usize> = (0..board.shots.len()).collect();
                let moved = order.remove(from);
                order.insert(to, moved);
                let shot = board.shots.remove(from);
                board.shots.insert(to, shot);
                let mut shifts = vec![0.0; before.len()];
                for (old, (start, _)) in order.into_iter().zip(shot_spans(board)) {
                    shifts[old] = start - before[old].0;
                }
                recompute_board_cues(&mut next);
                if let Some(length) = next.scenes.first().map(|s| s.duration) {
                    let together = |a: usize, b: usize| (shifts[a] - shifts[b]).abs() < EDGE_EPS;
                    let count = before.len();
                    let total = before[count - 1].1;
                    move_layers_with_shots(&mut next, length, |_, span| {
                        let home = shot_of(span, &before).or_else(|| {
                            // A layer over several shots moves only when they all move together.
                            let mut under = (0..count).filter(|&i| {
                                let (from, to) = before[i];
                                span.0 < to - EDGE_EPS && span.1 > from + EDGE_EPS
                            });
                            let first = under.next()?;
                            under.all(|i| together(i, first)).then_some(first)
                        })?;
                        // A held frame may go on over the shots that move along with its own, and
                        // past the last shot.
                        let first = (0..home).rev().take_while(|&i| together(i, home)).last();
                        let last = (home..count).take_while(|&i| together(i, home)).last();
                        let from = before[first.unwrap_or(home)].0;
                        let to = before[last.unwrap_or(home)].1;
                        let by = shifts[home];
                        let ends_last = to + by > total - EDGE_EPS;
                        let to = if ends_last { f64::INFINITY } else { to };
                        Some(ShotMove {
                            by,
                            hold: (from, to),
                        })
                    });
                }
                Ok(TimelineEditOutcome {
                    document: next,
                    summary: "Reordered shot.".to_string(),
                    select_layer_ids: Vec::new(),
                    select_shot_ids: vec![shot_id.clone()],
                })
            } else {
                let from = next
                    .scenes
                    .iter()
                    .position(|s| s.id == *shot_id)
                    .ok_or_else(|| "Scene not found.".to_string())?;
                let to = (*target_index).min(next.scenes.len().saturating_sub(1));
                if from == to {
                    return Ok(TimelineEditOutcome {
                        document: next,
                        summary: "No change.".to_string(),
                        select_layer_ids: Vec::new(),
                        select_shot_ids: vec![shot_id.clone()],
                    });
                }
                let scene = next.scenes.remove(from);
                next.scenes.insert(to, scene);
                Ok(TimelineEditOutcome {
                    document: next,
                    summary: "Reordered scene.".to_string(),
                    select_layer_ids: Vec::new(),
                    select_shot_ids: vec![shot_id.clone()],
                })
            }
        }
    }
}

/// Applies `op`, saves a new project revision atomically, and records an isolated undoable turn
/// in `AgentState` so `Cmd+Z` / `Cmd+Shift+Z` and agent reads stay in sync.
pub async fn commit_timeline_edit(
    svc: &AgentService,
    project_id: &str,
    op: &TimelineEditOp,
) -> Result<CommittedTimelineEdit, AgentError> {
    let entry = svc
        .store()
        .get_project(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let state = svc.agent_state().read(project_id).await?;
    let outcome = apply_timeline_edit(&entry.document, op).map_err(AgentError::InvalidInput)?;

    let updated = svc
        .store()
        .update_project(
            project_id,
            outcome.document,
            entry.revision,
            UpdateProjectOptions::with_ops_merge(),
        )
        .await?;
    let new_rev = updated.entry.revision;
    let new_codes = assign_codes(&state.codes, &updated.entry.document, &Default::default());
    let now_ms = Utc::now().timestamp_millis();

    svc.agent_state()
        .update(project_id, |draft| {
            draft.codes = new_codes.clone();
            // Isolate each user timeline edit in its own turn so Cmd+Z undoes one action at a time.
            draft.turn_break = Some(true);
            let turn = current_turn(draft, now_ms);
            turn.calls = turn.calls.max(1);
            turn.edits.push(json!({
                "before": entry.revision,
                "after": new_rev,
                "ops": 1,
                "at": Utc::now().to_rfc3339(),
                "source": "user_timeline",
                "summary": outcome.summary,
            }));
            draft.turn_break = Some(true);
        })
        .await?;

    Ok(CommittedTimelineEdit {
        rev: new_rev,
        summary: outcome.summary,
        select_layer_ids: outcome.select_layer_ids,
        select_shot_ids: outcome.select_shot_ids,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_schema::{
        Board, BoardCrop, BoardFollow, BoardInPoint, BoardPacing, BoardShot, BoardSound,
        BoardSubject, BoardText, LayerType, create_document, create_layer_with_id,
    };

    fn sample_doc() -> Document {
        let mut doc = create_document();
        doc.scenes[0].duration = 10.0;

        let mut video = create_layer_with_id(LayerType::Video, "vid1");
        video.name = "Opening".to_string();
        video.media_start = 1.0;
        video.media_duration = 5.0;
        video.media_offset = 0.5;
        video.media_source_duration = 8.0;

        let mut group = create_layer_with_id(LayerType::Group, "grp1");
        group.name = "Title group".to_string();
        set_non_media_span(&mut group, 2.0, 6.0, 10.0);

        let mut title = create_layer_with_id(LayerType::Text, "txt1");
        title.name = "Title".to_string();
        title.text = "Hello".to_string();
        title.parent_id = None;
        set_non_media_span(&mut title, 2.0, 6.0, 10.0);

        let mut child = create_layer_with_id(LayerType::Rectangle, "child1");
        child.name = "Underline".to_string();
        child.parent_id = Some("grp1".to_string());
        set_non_media_span(&mut child, 2.0, 6.0, 10.0);

        let mut audio = create_layer_with_id(LayerType::Audio, "aud1");
        audio.name = "Beat".to_string();
        audio.src = "/api/media/m1".to_string();
        audio.media_start = 0.0;
        audio.media_duration = 10.0;

        doc.scenes[0].layers = vec![video, group, title, child, audio];
        doc
    }

    #[test]
    fn delete_move_trim_split_duplicate_mute_layers() {
        let doc = sample_doc();

        // Delete parent group cascades to child.
        let del = apply_timeline_edit(
            &doc,
            &TimelineEditOp::DeleteLayers {
                scene_index: 0,
                layer_ids: vec!["grp1".to_string()],
            },
        )
        .expect("delete");
        assert!(!del.document.scenes[0].layers.iter().any(|l| l.id == "grp1"));
        assert!(
            !del.document.scenes[0]
                .layers
                .iter()
                .any(|l| l.id == "child1")
        );
        assert_eq!(del.document.scenes[0].layers.len(), 3);

        // Move clamps at 0.0 when pulling past start.
        let moved = apply_timeline_edit(
            &doc,
            &TimelineEditOp::MoveLayers {
                scene_index: 0,
                layer_ids: vec!["vid1".to_string()],
                delta_secs: -3.0,
            },
        )
        .expect("move");
        let vid = moved.document.scenes[0]
            .layers
            .iter()
            .find(|l| l.id == "vid1")
            .unwrap();
        assert!((vid.media_start - 0.0).abs() < 1e-3);

        // Trim start pulls offset back only to 0.0.
        let trimmed = apply_timeline_edit(
            &doc,
            &TimelineEditOp::TrimLayer {
                scene_index: 0,
                layer_id: "vid1".to_string(),
                new_start: 0.0,
                new_end: 6.0,
                edge: TrimEdge::Start,
            },
        )
        .expect("trim start");
        let vid = trimmed.document.scenes[0]
            .layers
            .iter()
            .find(|l| l.id == "vid1")
            .unwrap();
        assert!((vid.media_offset - 0.0).abs() < 1e-3);
        assert!((vid.media_start - 0.5).abs() < 1e-3);

        // Split non-media layer yields two clean halves.
        let split_txt = apply_timeline_edit(
            &doc,
            &TimelineEditOp::SplitLayers {
                scene_index: 0,
                layer_ids: vec!["txt1".to_string()],
                at_secs: 4.0,
            },
        )
        .expect("split text");
        assert_eq!(split_txt.select_layer_ids.len(), 1);
        let first = split_txt.document.scenes[0]
            .layers
            .iter()
            .find(|l| l.id == "txt1")
            .unwrap();
        let second = split_txt.document.scenes[0]
            .layers
            .iter()
            .find(|l| l.id == split_txt.select_layer_ids[0])
            .unwrap();
        assert_eq!(layer_time_span(first, 10.0), (2.0, 4.0));
        assert_eq!(layer_time_span(second, 10.0), (4.0, 6.0));

        // Duplicate adds a new root ID.
        let dup = apply_timeline_edit(
            &doc,
            &TimelineEditOp::DuplicateLayers {
                scene_index: 0,
                layer_ids: vec!["aud1".to_string()],
            },
        )
        .expect("duplicate");
        assert_eq!(dup.select_layer_ids.len(), 1);
        assert_eq!(dup.document.scenes[0].layers.len(), 6);

        // Mute sets visible=false on audio.
        let muted = apply_timeline_edit(
            &doc,
            &TimelineEditOp::ToggleMuteLayers {
                scene_index: 0,
                layer_ids: vec!["aud1".to_string()],
                muted: true,
            },
        )
        .expect("mute");
        let aud = muted.document.scenes[0]
            .layers
            .iter()
            .find(|l| l.id == "aud1")
            .unwrap();
        assert!(!aud.visible);
    }

    /// `doc` with a storyboard of shots `s1`, `s2`, ... of these lengths.
    fn with_board(mut doc: Document, lengths: &[f64]) -> Document {
        let mut cue = 0.0;
        let mut shots = Vec::new();
        for (index, &dur) in lengths.iter().enumerate() {
            let id = format!("s{}", index + 1);
            shots.push(BoardShot {
                why: id.clone(),
                id,
                cue,
                dur,
                pacing: BoardPacing::Free,
                media: "none".to_string(),
                in_point: BoardInPoint::None("none".to_string()),
                crop: BoardCrop::Keyword("whole".to_string()),
                subject: BoardSubject::None("none".to_string()),
                follow: BoardFollow::None,
                text: BoardText::None("none".to_string()),
                sound: BoardSound::None("none".to_string()),
                move_spec: None,
                alts: Vec::new(),
                speed: None,
                lift: None,
                drop: None,
                extra: BTreeMap::new(),
            });
            cue += dur;
        }
        doc.board = Some(Board {
            rev: 1,
            music: "none".to_string(),
            calls: Vec::new(),
            open: Vec::new(),
            shots,
            extra: BTreeMap::new(),
        });
        doc
    }

    fn clip(id: &str, start: f64, end: f64) -> Layer {
        let mut layer = create_layer_with_id(LayerType::Video, id);
        layer.media_start = start;
        layer.media_duration = end - start;
        layer.media_source_duration = 60.0;
        layer
    }

    /// Three shots (0-4, 4-6, 6-10 s) cut like a real edit: a dissolve between the first two,
    /// titles that are open to the start and the end of the video, a title over two shots,
    /// captions and music over everything, and a clip that plays 7-8 s and holds its first and
    /// last frame around that.
    fn film() -> Document {
        let text = |id: &str| create_layer_with_id(LayerType::Text, id);
        let mut opening = text("opening");
        set_non_media_span(&mut opening, 0.0, 4.0, 10.0);
        let mut closing = text("closing");
        set_non_media_span(&mut closing, 6.0, 10.0, 10.0);
        let mut over_two = text("over-two");
        set_non_media_span(&mut over_two, 4.5, 9.0, 10.0);
        let mut group = create_layer_with_id(LayerType::Group, "group");
        set_non_media_span(&mut group, 6.5, 9.5, 10.0);
        let mut child = text("child");
        child.parent_id = Some("group".to_string());
        let mut music = create_layer_with_id(LayerType::Audio, "music");
        music.src = "/api/media/m1".to_string();
        music.media_duration = 10.0;
        let mut held = clip("held", 7.0, 8.0);
        held.media_freeze = MediaFreeze::Both;

        let mut doc = create_document();
        doc.scenes[0].duration = 10.0;
        doc.scenes[0].layers = vec![
            clip("a", 0.0, 4.3),
            clip("b", 3.7, 6.0),
            clip("c", 6.0, 10.0),
            opening,
            closing,
            over_two,
            group,
            child,
            text("captions"),
            music,
            held,
        ];
        with_board(doc, &[4.0, 2.0, 4.0])
    }

    fn span(doc: &Document, id: &str) -> (f64, f64) {
        let scene = &doc.scenes[0];
        let layer = scene.layers.iter().find(|l| l.id == id).expect(id);
        let (start, end) = layer_time_span(layer, scene.duration);
        (round3(start), round3(end))
    }

    /// Whether a layer is on screen at each of these times.
    fn seen(doc: &Document, id: &str, times: &[f64]) -> Vec<bool> {
        let scene = &doc.scenes[0];
        let layer = scene.layers.iter().find(|l| l.id == id).expect(id);
        let shows = |&time: &f64| {
            kino_anim::evaluate::layer_shows(layer, time, Some(scene.duration)).unwrap()
        };
        times.iter().map(shows).collect()
    }

    #[test]
    fn a_held_frame_fills_its_shot_after_every_shot_edit() {
        let edit = |op: TimelineEditOp| apply_timeline_edit(&film(), &op).expect("edit").document;
        let reorder = |id: &str, to: usize| {
            edit(TimelineEditOp::ReorderShot {
                shot_id: id.to_string(),
                target_index: to,
            })
        };

        let deleted = edit(TimelineEditOp::DeleteShots {
            shot_ids: vec!["s1".to_string()],
        });
        assert_eq!(seen(&deleted, "held", &[2.1, 5.9]), [true, true]);

        let trimmed = edit(TimelineEditOp::TrimShot {
            shot_id: "s2".to_string(),
            new_duration: 7.0,
        });
        assert_eq!(seen(&trimmed, "held", &[11.1, 14.9]), [true, true]);

        // The copy lies above the shots around it, so it must not hold its frames over them.
        let doubled = edit(TimelineEditOp::DuplicateShots {
            shot_ids: vec!["s3".to_string()],
        });
        assert_eq!(seen(&doubled, "held", &[6.1, 9.9]), [true, true]);
        let layers = &doubled.scenes[0].layers;
        let copy = layers
            .iter()
            .find(|l| l.media_freeze == MediaFreeze::Both && l.id != "held")
            .unwrap();
        assert_eq!(
            seen(&doubled, &copy.id, &[9.9, 10.1, 13.9]),
            [false, true, true]
        );

        // First of all shots: it stops where the next shot starts.
        let first = reorder("s3", 0);
        assert_eq!(seen(&first, "held", &[0.1, 3.9, 4.1]), [true, true, false]);
        // Now before the shot that went last.
        let middle = reorder("s1", 2);
        assert_eq!(seen(&middle, "held", &[2.1, 5.9, 6.1]), [true, true, false]);
    }

    #[test]
    fn reordering_a_shot_moves_its_layers_and_leaves_what_runs_over_the_move() {
        let reorder = |doc: &Document, id: &str, to: usize| {
            let op = TimelineEditOp::ReorderShot {
                shot_id: id.to_string(),
                target_index: to,
            };
            apply_timeline_edit(doc, &op).expect("reorder").document
        };

        // The last shot goes first: the other two follow it, 4 s later.
        let doc = reorder(&film(), "s3", 0);
        let ids: Vec<&str> = doc
            .board
            .as_ref()
            .unwrap()
            .shots
            .iter()
            .map(|s| s.id.as_str())
            .collect();
        assert_eq!(ids, ["s3", "s1", "s2"]);
        assert_eq!(doc.scenes[0].duration, 10.0);
        assert_eq!(span(&doc, "c"), (0.0, 4.0));
        assert_eq!(span(&doc, "a"), (4.0, 8.3));
        assert_eq!(span(&doc, "b"), (7.7, 10.0));
        // Titles that were open to an end of the video stay inside their shot.
        assert_eq!(span(&doc, "closing"), (0.0, 4.0));
        assert_eq!(span(&doc, "opening"), (4.0, 8.0));
        assert_eq!(span(&doc, "group"), (0.5, 3.5));
        // What runs over shots that part ways keeps its time: titles, captions and music.
        assert_eq!(span(&doc, "over-two"), (4.5, 9.0));
        assert_eq!(span(&doc, "captions"), (0.0, 10.0));
        assert_eq!(span(&doc, "music"), (0.0, 10.0));

        // And back again.
        let back = reorder(&doc, "s3", 2);
        for id in ["a", "b", "c", "opening", "closing", "group"] {
            assert_eq!(span(&back, id), span(&film(), id), "{id}");
        }

        // A title over two shots that move together moves with them.
        let doc = reorder(&film(), "s1", 2);
        assert_eq!(span(&doc, "over-two"), (0.5, 5.0));
        assert_eq!(span(&doc, "a"), (6.0, 10.0));
        // The dissolve's first 0.3 s would play before the video starts: it is cut off.
        assert_eq!(span(&doc, "b"), (0.0, 2.0));
        let b = doc.scenes[0].layers.iter().find(|l| l.id == "b").unwrap();
        assert_eq!(b.media_offset, 0.3);
    }

    #[test]
    fn deleting_trimming_and_duplicating_shots_moves_each_clip_once() {
        let moved = apply_timeline_edit(
            &film(),
            &TimelineEditOp::MoveLayers {
                scene_index: 0,
                layer_ids: vec!["b".to_string()],
                delta_secs: 1.0,
            },
        )
        .expect("move");
        assert_eq!(span(&moved.document, "b"), (4.7, 7.0));

        let edit = |op: TimelineEditOp| apply_timeline_edit(&film(), &op).expect("edit").document;
        let deleted = edit(TimelineEditOp::DeleteShots {
            shot_ids: vec!["s1".to_string()],
        });
        assert!(!deleted.scenes[0].layers.iter().any(|l| l.id == "a"));
        assert_eq!(span(&deleted, "c"), (2.0, 6.0));
        assert_eq!(span(&deleted, "closing"), (2.0, 6.0));

        let trimmed = edit(TimelineEditOp::TrimShot {
            shot_id: "s2".to_string(),
            new_duration: 7.0,
        });
        assert_eq!(span(&trimmed, "c"), (11.0, 15.0));
        assert_eq!(span(&trimmed, "closing"), (11.0, 15.0));

        let doubled = edit(TimelineEditOp::DuplicateShots {
            shot_ids: vec!["s3".to_string()],
        });
        let spans: Vec<(f64, f64)> = doubled.scenes[0]
            .layers
            .iter()
            .filter(|l| l.layer_type == LayerType::Video)
            .map(|l| span(&doubled, &l.id))
            .collect();
        assert!(
            spans.contains(&(6.0, 10.0)) && spans.contains(&(10.0, 14.0)),
            "{spans:?}"
        );
        assert_eq!(span(&doubled, "closing"), (6.0, 10.0));
    }

    #[test]
    fn board_shots_delete_trim_duplicate_reorder_and_refuse_last() {
        let doc = with_board(sample_doc(), &[4.0, 6.0]);

        let err = apply_timeline_edit(
            &doc,
            &TimelineEditOp::DeleteShots {
                shot_ids: vec!["s1".to_string(), "s2".to_string()],
            },
        )
        .unwrap_err();
        assert!(err.contains("last shot"));

        let trimmed = apply_timeline_edit(
            &doc,
            &TimelineEditOp::TrimShot {
                shot_id: "s1".to_string(),
                new_duration: 6.0,
            },
        )
        .expect("trim shot");
        assert_eq!(trimmed.document.board.as_ref().unwrap().shots[0].dur, 6.0);
        assert_eq!(trimmed.document.board.as_ref().unwrap().shots[1].cue, 6.0);

        let reordered = apply_timeline_edit(
            &doc,
            &TimelineEditOp::ReorderShot {
                shot_id: "s2".to_string(),
                target_index: 0,
            },
        )
        .expect("reorder");
        assert_eq!(reordered.document.board.as_ref().unwrap().shots[0].id, "s2");
        assert_eq!(reordered.document.board.as_ref().unwrap().shots[1].cue, 6.0);

        let duped = apply_timeline_edit(
            &doc,
            &TimelineEditOp::DuplicateShots {
                shot_ids: vec!["s1".to_string()],
            },
        )
        .expect("dup shot");
        assert_eq!(duped.document.board.as_ref().unwrap().shots.len(), 3);
    }

    #[tokio::test]
    async fn commit_timeline_edit_supports_history_undo_and_redo() {
        let _perf = crate::tests::perf_gate().read().await;
        let dir = std::env::temp_dir().join(format!(
            "kino-timeline-edit-test-{}-{}",
            std::process::id(),
            Utc::now().timestamp_nanos_opt().unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(&dir);
        let svc = AgentService::open(crate::ServiceConfig::new(&dir)).expect("open service");
        let created = svc
            .store()
            .create_project(sample_doc(), None)
            .await
            .expect("create project");
        let pid = created.document.id;

        let committed = commit_timeline_edit(
            &svc,
            &pid,
            &TimelineEditOp::DeleteLayers {
                scene_index: 0,
                layer_ids: vec!["vid1".to_string()],
            },
        )
        .await
        .expect("commit delete");
        assert_eq!(committed.rev, 2);

        let after_del = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !after_del.document.scenes[0]
                .layers
                .iter()
                .any(|l| l.id == "vid1")
        );

        svc.call(
            crate::types::ToolVerb::History,
            json!({ "action": "undo", "project": pid }),
            crate::types::CallerContext::for_channel("desktop"),
        )
        .await
        .expect("undo");
        let after_undo = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap();
        assert!(
            after_undo.document.scenes[0]
                .layers
                .iter()
                .any(|l| l.id == "vid1")
        );

        svc.call(
            crate::types::ToolVerb::History,
            json!({ "action": "redo", "project": pid }),
            crate::types::CallerContext::for_channel("desktop"),
        )
        .await
        .expect("redo");
        let after_redo = svc
            .store()
            .get_project_readonly(&pid)
            .await
            .unwrap()
            .unwrap();
        assert!(
            !after_redo.document.scenes[0]
                .layers
                .iter()
                .any(|l| l.id == "vid1")
        );

        let _ = std::fs::remove_dir_all(&dir);
    }
}
