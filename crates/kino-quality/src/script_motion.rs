//! Script layers draw their picture from code, so the check view sees them stand still even while
//! their picture plays (a Rive animation, a 3D model turning). The check asks the app to draw them
//! instead: [`script_motion_times`] names the times to draw,
//! only where nothing else moves for longer than `held_static` allows and a script layer shows,
//! and [`mark_script_motion`] marks the layer moving (`samples.moving`, as particles and typed
//! text are) where its picture changed between two of those times. The app draws and compares
//! the pictures ([`ScriptPictures`]).

use std::collections::{BTreeSet, HashMap};

use kino_schema::{LayerType, Scene};

use crate::check_view::{CheckView, ViewItem, runs};
use crate::rules::motion::still_motion_at;

/// Seconds between two drawn pictures: under the half second `held_static` looks back, and never a
/// whole number of a loop's frames at 24 or 30 fps (10.8 and 13.5 frames), so a loop of 0.5 s or
/// 1 s is not drawn at the same moment each time and read as still.
pub const SCRIPT_MOTION_STEP: f64 = 0.45;
/// `held_static`'s bar: shorter still stretches need no drawing.
const STILL_SECONDS: f64 = 1.5;
/// At most this many times a check draws (54 s of still script layer).
const MOST_TIMES: usize = 120;

/// Per script layer id, each pair of drawn times and whether the picture differed between them.
pub type ScriptChanges = HashMap<String, Vec<(f64, f64, bool)>>;

/// Draws script layers for the check and compares their pictures.
pub trait ScriptPictures: Send + Sync {
    /// The layers `layer_ids` of `scene` drawn at `times` (scene seconds), each time compared with
    /// the one before when they are at most one step apart. `None` when the drawing did not finish
    /// (the check then judges the layers as still and its answer is not kept).
    fn changes(&self, scene: &Scene, layer_ids: &[String], times: &[f64]) -> Option<ScriptChanges>;
}

/// What to draw: the layers and the times.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct ScriptMotionWanted {
    pub layer_ids: Vec<String>,
    pub times: Vec<f64>,
}

fn shows(item: &ViewItem, index: usize) -> bool {
    item.kind == LayerType::Script && !item.is_mask && item.samples.opacity[index] >= 0.05
}

fn layer_id_of(item: &ViewItem) -> &str {
    if item.source.layer_id.is_empty() {
        &item.id
    } else {
        &item.source.layer_id
    }
}

fn round(time: f64) -> f64 {
    (time * 100.0).round() / 100.0
}

/// The times run every [`SCRIPT_MOTION_STEP`] s through each stretch over 1.5 s where nothing else
/// moves and a script layer shows, from one step before it; the layers are the script layers shown
/// there. Empty lists when there is nothing to draw.
pub fn script_motion_times(view: &CheckView) -> ScriptMotionWanted {
    if !view.items.iter().any(|item| item.kind == LayerType::Script) || view.times.is_empty() {
        return ScriptMotionWanted::default();
    }
    let still: Vec<_> = runs(view.times.len(), |index| {
        view.items.iter().any(|item| shows(item, index))
            && !still_motion_at(view, index)
            && !view.in_rest(view.times[index])
    })
    .into_iter()
    .filter(|run| run.length as f64 / view.fps > STILL_SECONDS)
    .collect();
    // Hundredths of a second, so the same time from two stretches counts once.
    let mut times: BTreeSet<i64> = BTreeSet::new();
    let mut layer_ids: Vec<String> = Vec::new();
    for run in still {
        let (from, to) = (view.times[run.from], view.times[run.to]);
        let mut time = (from - SCRIPT_MOTION_STEP).max(0.0);
        while time <= to + 1e-6 && times.len() < MOST_TIMES {
            times.insert((round(time) * 100.0).round() as i64);
            time += SCRIPT_MOTION_STEP;
        }
        for index in run.from..=run.to {
            for item in view.items.iter().filter(|item| shows(item, index)) {
                let id = layer_id_of(item);
                if !layer_ids.iter().any(|seen| seen == id) {
                    layer_ids.push(id.to_string());
                }
            }
        }
    }
    ScriptMotionWanted {
        layer_ids,
        times: times.into_iter().map(|t| t as f64 / 100.0).collect(),
    }
}

/// Marks each script item moving at the samples after a time its picture changed. A pair that did
/// not change, or was not drawn, leaves the samples as they were.
pub fn mark_script_motion(view: &mut CheckView, changes: &ScriptChanges) {
    let count = view.times.len();
    let times = view.times.clone();
    for item in &mut view.items {
        if item.kind != LayerType::Script {
            continue;
        }
        let Some(pairs) = changes.get(layer_id_of(item)) else {
            continue;
        };
        if !pairs.iter().any(|pair| pair.2) {
            continue;
        }
        for (index, &time) in times.iter().enumerate() {
            let changed = pairs
                .iter()
                .any(|&(from, to, changed)| changed && time > from && time <= to);
            if changed && shows(item, index) {
                item.samples.moving.get_or_insert_with(|| vec![0u8; count])[index] = 1;
            }
        }
    }
}

/// Draws and marks the script layers of `view` with `pictures`. False when the drawing did not
/// finish (the answer is then not to be kept).
pub fn apply_script_motion(view: &mut CheckView, pictures: &dyn ScriptPictures) -> bool {
    let wanted = script_motion_times(view);
    if wanted.times.is_empty() {
        return true;
    }
    match pictures.changes(&view.scene, &wanted.layer_ids, &wanted.times) {
        Some(changes) => {
            mark_script_motion(view, &changes);
            true
        }
        None => false,
    }
}
