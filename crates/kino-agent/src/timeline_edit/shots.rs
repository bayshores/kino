//! Which shot a layer belongs to, and moving layers together with their shots.

use super::*;

/// When each storyboard shot plays: one after the other, from 0 s.
pub(super) fn shot_spans(board: &Board) -> Vec<(f64, f64)> {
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
pub(super) fn shot_of((start, end): (f64, f64), shots: &[(f64, f64)]) -> Option<usize> {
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
pub(super) fn counts_from(span: (f64, f64), shots: &[(f64, f64)]) -> f64 {
    shot_of(span, shots).map_or(span.0, |home| shots[home].0)
}

/// How a shot edit moves a layer.
#[derive(Clone, Copy)]
pub(super) struct ShotMove {
    /// The seconds it moves.
    pub(super) by: f64,
    /// Before the move, the seconds in which a clip may hold its first and last frame
    /// (`mediaFreeze`). It keeps to them only where new neighbors would be covered by it.
    pub(super) hold: (f64, f64),
}

impl ShotMove {
    /// The shots keep their order, so a held frame goes on as far as it did.
    pub(super) fn in_order(by: f64) -> Self {
        let hold = (f64::NEG_INFINITY, f64::INFINITY);
        Self { by, hold }
    }
}

/// Every shot edit (delete, trim, duplicate, reorder) moves the video here, so the storyboard and
/// the picture cannot part. `move_of` gives, for a layer's id and time span, how it moves
/// (None: it is left alone). A grouped layer goes where its group goes. The first scene, which the
/// storyboard describes, becomes `duration` seconds long.
pub(super) fn move_layers_with_shots(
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
pub(super) fn keep_to_span(
    layer: &mut Layer,
    (start, end): (f64, f64),
    hold: (f64, f64),
    scene_dur: f64,
) {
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
pub(super) fn recompute_board_cues(doc: &mut Document) {
    if let Some(board) = &mut doc.board {
        let mut cursor = 0.0_f64;
        for shot in &mut board.shots {
            shot.cue = round3(cursor);
            shot.dur = round3(shot.dur.max(MIN_SHOT_DURATION));
            cursor += shot.dur;
        }
    }
}
