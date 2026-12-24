//! `cut_out {layer, output?, engine?,...}`: Apple Vision
//! finds the subject of a picture or a clip through the kino-cutout helper, the matte is cleaned
//! (holes, edge, a five-frame median), grown, feathered and faded at open edges, and the result
//! goes into the library as "<name> (subject).webm" (".png" for a picture), "(silhouette)" or
//! "(matte).mp4". A copy of the layer right above it (or above `above`, or above the text that
//! `behind` names) plays it. Two cut-outs run at a time (`AT_ONCE`); the finished file is kept, keyed by the
//! source file's size and modified time and the settings, then the frames it holds when it is a
//! part of the clip (`<key>.json`, `<key>-<first>-<end>.json`), so the same cut-out answers at
//! once. Vision's own mattes are kept too (`cache/cutout-mattes`), so `keep` and `drop` mend a
//! cut-out without asking it again. Only the part of the clip the copy plays is cut out; an edit that makes the copy play
//! more of it cuts out the longer part (`grow`).
//! An edit waits up to 50 s for a cut-out being made (30 s more when it is that close to done);
//! past that it answers that the cut-out is still being made, which goes on in the background.

use std::collections::HashMap;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc::{channel, sync_channel};
use std::sync::{Arc, LazyLock, OnceLock};
use std::time::{Duration, Instant};

use kino_ops::{OperationContext, UploadedMediaRecord, apply_operations, duplicate_layers};
use kino_render_gpu::ffmpeg_pipe::FRAME_RATE_TAG;
use kino_schema::color::hex_rgba;
use kino_schema::{Animation, Document, Layer, VisibilityAnimation};
use rayon::prelude::*;
use serde_json::{Map, Value, json};
use tokio::sync::Semaphore;

use crate::AgentService;
use crate::clean_background::{self, Backdrop};
use crate::cutout_matte::{
    DEFAULT_OPEN_EDGES, EdgeRefiner, HOLE_SHARE, HeldFrame, Holder, PLATE_FRAMES, PLATE_SIDE,
    Plate, PlateBuilder, REFINE_RADIUS, Steadier, clean_matte, crispen, fill_holes, finish_matte,
    finish_subject, is_empty, luma_from_bgra, matte_box, matte_shape, refine_edges, shape_size,
    soft_counts, yuv_from_bgra,
};
use crate::cutout_mend::{Area, Keyed, Mark, Mender, SLIP, Seen};
use crate::cutout_outline::{OUTLINE_POINTS, OUTLINE_STEP, outline_path_data, points_box};
use crate::file_cache::{cache_key, file_stamp, prune};
use crate::local_models::NotYet;
use crate::numbers::round;
use crate::reach_ops::Reached;
use crate::refs::{RefKind, RefResolver};
use crate::track_op::{cutout_helper, library_file, probe_video};

/// Bumped when the cut-out's look changes, so old kept files are not reused (4: a subject clip's
/// edge is cleaned against the plate and takes the solid subject's color; 5: a lost subject is held
/// over a gap of any length; 6: what the plate key opened in the figure is closed again and loose
/// scraps are dropped).
const CUTOUT_FORMAT: u32 = 6;
/// Vision is given the picture at most this long on its long side (`ANALYSIS_SIDE`).
const ANALYSIS_SIDE: f64 = 1920.0;
/// Every this many frames the subject's box is read for the receipt (`OUTLINE_DEFAULTS.step`).
const BOX_STEP: usize = 4;
/// Up to this many [t, x0, y0, x1, y1] rows go in the layer's subjectPath (`PATH_SAMPLES`).
const PATH_SAMPLES: usize = 24;
/// The most kept cut-out records; the oldest go first.
const MAX_CACHED_CUTOUTS: usize = 200;
/// The mattes Vision found are kept packed (about 90 KB a 1080p frame) so a cut-out made again
/// with other settings does not ask it again: this many bytes in all, the oldest go first.
const MAX_KEPT_MATTES: u64 = 512 << 20;
/// The most marks in one keep or drop.
const MAX_MARKS: usize = 24;
/// A person cut-out softer than this share is called see-through (`PERSON_SOFT`).
const PERSON_SOFT: f64 = 0.35;
const MAX_FPS: f64 = 60.0;
/// A cut-out made for a move leaves these effects on the clip (`MOVE_DROPS`).
const MOVE_DROPS: &[&str] = &["glow", "tritone", "duotone"];

/// How many cut-outs are made at a time: Vision gives 1.6 times the frames a second when two ask it,
/// and hardly more with three.
pub(crate) const AT_ONCE: usize = 2;
static TURNS: Semaphore = Semaphore::const_new(AT_ONCE);

const BACKGROUND_OF: &str = "backgroundOf";
const OUTPUTS: &[&str] = &["subject", "background", "silhouette", "matte", "outline"];
const ENGINES: &[&str] = &["auto", "subject", "person", "color"];
const FIELDS: &[&str] = &[
    "type",
    "op",
    "layer",
    "layerId",
    "scene",
    "sceneId",
    "output",
    "engine",
    "grow",
    "feather",
    "color",
    "invert",
    "points",
    "exclude",
    "time",
    "keep",
    "drop",
    "above",
    "behind",
    "name",
    "refine",
    "fillHoles",
    "openEdges",
    "edge",
    "width",
    "step",
    "detail",
    "at",
    "dur",
    "until",
    "keepInside",
    "referenceId",
    "behindText",
    "forMove",
    "optional",
];

pub fn help() -> &'static str {
    "cut_out {layer, output?:\"subject\"|\"background\"|\"silhouette\"|\"matte\"|\"outline\", engine?:\"auto\"|\"subject\"|\"person\"|\"color\", grow?, feather?, color?, invert?, points?, exclude?, time?, keep?, drop?, openEdges?:\"extend\"|\"fade\"|\"keep\"|px, edge?:\"auto\"|\"crisp\"|\"soft\", refine?, fillHoles?, above?, behind?, name?, at?, dur?, until?, width?, step?, detail?}: Apple Vision finds the subject of a video or image layer on this computer (no download) and a copy of the layer named \"<layer>-<output>\" (or name) plays it right above the layer: subject keeps its own pixels around a clear background, background is the clip without its subject (what other frames of the shot show there, and paint where none does; keep boxes take a shadow away too), silhouette fills it with color (default #ffffff), matte is white on black (invert: black on white) for create_mask, outline is a path layer of the subject's edge that morphs with it (stroke color, width px, a shape every step frames of up to detail points). grow and feather are layer pixels. above puts the copy above that layer; behind names a text layer that goes behind the subject (the text moves right above the clip, the copy above the text). points [[x%,y%],...] keep only the objects under them (exclude drops some; time: file seconds where they were pointed), followed through the clip. keep and drop mend the cut-out by hand: lists of [x%,y%], [x%,y%,w%,h%] or {point|box, from?, to?} (scene seconds); sent again on the same layer they replace its cut-out, and Vision is not asked again. at, dur and until (scene seconds or \"cue:<name>\") give the copy its own span. engine \"color\" {layer, color?:\"auto\"|hex, keepInside?} clears the flat background of an image layer in place (the border's most common color, or color; keepInside clears only what joins the edge). Videos up to 1080p; the finished file is kept, so the same cut-out answers at once."
}

/// at, until (scene seconds or "cue:<name>", resolved in apply) and dur (`cutOutSpan`).
fn check_span(obj: &Map<String, Value>) -> Result<(), String> {
    for field in ["at", "until"] {
        let Some(value) = obj.get(field) else {
            continue;
        };
        if value.as_str().is_some_and(|s| s.starts_with("cue:")) {
            continue;
        }
        if !value.as_f64().is_some_and(|n| (0.0..=86400.0).contains(&n)) {
            return Err(format!(
                "{field} must be scene seconds (0 or more) or \"cue:<name>\", not {value}."
            ));
        }
    }
    if let Some(dur) = obj.get("dur")
        && !dur.as_f64().is_some_and(|d| d > 0.0 && d <= 86400.0)
    {
        return Err(format!(
            "dur must be seconds above 0 (how long the copy shows), not {dur}."
        ));
    }
    if obj.contains_key("dur") && obj.contains_key("until") {
        return Err(
            "cut_out takes dur (how long the copy shows) or until (when it hides), not both."
                .into(),
        );
    }
    if let (Some(at), Some(until)) = (
        obj.get("at").and_then(Value::as_f64),
        obj.get("until").and_then(Value::as_f64),
    ) && until <= at
    {
        return Err(format!(
            "until ({until} s) must be after at ({at} s): the copy shows from at until until."
        ));
    }
    Ok(())
}

fn thousandth(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

/// A scene time from at or until: seconds, or a cue's time.
fn scene_seconds(doc: &Document, op: &Value, field: &str) -> Result<Option<f64>, String> {
    let Some(value) = op.get(field) else {
        return Ok(None);
    };
    if let Some(name) = value.as_str().and_then(|s| s.strip_prefix("cue:")) {
        let cues = doc.cues.as_deref().unwrap_or_default();
        return cues
            .iter()
            .find(|cue| cue.name == name)
            .map(|cue| Some(cue.time))
            .ok_or_else(|| {
                format!(
                    "{field} {value}: there is no cue \"{name}\"{}.",
                    if cues.is_empty() {
                        " (set_cue {name, at} makes one)"
                    } else {
                        ""
                    }
                )
            });
    }
    Ok(value.as_f64())
}

/// The stretches [from, to] of 0..duration that a layer's Show and Hide leave it showing
/// (`shownSpans`).
fn shown_spans(layer: &Layer, duration: f64) -> Vec<[f64; 2]> {
    let mut spans = Vec::new();
    let mut from = 0.0;
    for (start, end) in kino_anim::hidden_ranges(&layer.animations, duration) {
        if start > from {
            spans.push([from, start]);
        }
        from = end;
    }
    if from < duration {
        spans.push([from, duration]);
    }
    spans
        .into_iter()
        .map(|[a, b]| [thousandth(a), thousandth(b)])
        .collect()
}

/// The copy's own span from at, dur and until (`requestedSpan`): from at (default the layer's own
/// Show) until until, or dur later, or the scene's end. None when none is given.
fn requested_span(
    doc: &Document,
    op: &Value,
    layer: &Layer,
    duration: f64,
) -> Result<Option<[f64; 2]>, String> {
    let at = scene_seconds(doc, op, "at")?;
    let until = scene_seconds(doc, op, "until")?;
    let dur = op.get("dur").and_then(Value::as_f64);
    if at.is_none() && until.is_none() && dur.is_none() {
        return Ok(None);
    }
    let from = at
        .or_else(|| shown_spans(layer, duration).first().map(|s| s[0]))
        .unwrap_or(0.0);
    let to = duration.min(until.unwrap_or(dur.map_or(duration, |d| from + d)));
    if from >= duration {
        return Err(format!(
            "the copy cannot show from {} s: the scene ends at {} s.",
            thousandth(from),
            thousandth(duration)
        ));
    }
    if to <= from {
        return Err(format!(
            "the copy's span is empty ({} to {} s); until must be after at.",
            thousandth(from),
            thousandth(to)
        ));
    }
    Ok(Some([thousandth(from), thousandth(to)]))
}

/// Seconds of the clip cut out before and after the part a span plays: room for the steadying
/// and held-shape passes, and for blends that read a neighbor frame.
const RANGE_MARGIN: f64 = 0.5;

/// The earliest and latest second of the clip's file that the layer plays during the scene span.
fn played_seconds(layer: &Layer, span: [f64; 2]) -> (f64, f64) {
    let steps = ((span[1] - span[0]) * 60.0).ceil().max(1.0) as usize;
    let (mut low, mut high) = (f64::INFINITY, 0.0f64);
    for step in 0..=steps {
        let time = span[0] + (span[1] - span[0]) * step as f64 / steps as f64;
        let clock = kino_anim::playback::resolve_playback(layer, time).time;
        let source = kino_anim::playback::media_frame_state(layer, clock).source_time;
        low = low.min(source);
        high = high.max(source);
    }
    (low, high)
}

/// The frames [first, end) a mark is on, its last moment too. A time from a receipt has two
/// decimals, so a frame counts from half a hundredth before it starts.
fn marked_frames(layer: &Layer, span: [f64; 2], fps: f64) -> (usize, usize) {
    let (low, high) = played_seconds(layer, span);
    let at = |second: f64| ((second + 0.0051) * fps).floor().max(0.0) as usize;
    (at(low), at(high) + 1)
}

/// The frames [first, end) of the clip's file (at `fps`, `total` in all) that the layer plays
/// during the scene span, with `margin` seconds before and after.
fn played_frames(
    layer: &Layer,
    span: [f64; 2],
    fps: f64,
    total: usize,
    margin: f64,
) -> (usize, usize) {
    let (low, high) = played_seconds(layer, span);
    let first = (((low - margin) * fps).floor().max(0.0) as usize).min(total - 1);
    let end = ((((high + margin) * fps).ceil() as usize) + 1).min(total);
    (first, end.max(first + 1))
}

/// The part of the clip to cut out for a layer over the scene span: what it plays, with a
/// margin. None when that is the whole clip.
fn source_frames(layer: &Layer, span: [f64; 2], fps: f64, total: usize) -> Option<(usize, usize)> {
    let (first, end) = played_frames(layer, span, fps, total, RANGE_MARGIN);
    (first > 0 || end < total).then_some((first, end))
}

/// The copy shows only inside its span (`withSpan`): its own Show at the start and Hide at the
/// end (none at the scene's edges), in place of the Show and Hide it copied from the layer.
fn with_span(doc: &mut Document, scene_id: &str, layer_id: &str, span: [f64; 2]) {
    let Some(scene) = doc.scenes.iter_mut().find(|s| s.id == scene_id) else {
        return;
    };
    let duration = scene.duration;
    let Some(layer) = scene.layers.iter_mut().find(|l| l.id == layer_id) else {
        return;
    };
    layer
        .animations
        .retain(|a| !matches!(a, Animation::Show(_) | Animation::Hide(_)));
    let visibility = |name: &str, start: f64, id: String| VisibilityAnimation {
        id,
        name: name.to_string(),
        start,
        enabled: None,
        extra: Default::default(),
    };
    if span[0] > 0.0 {
        layer.animations.push(Animation::Show(visibility(
            "Show",
            span[0],
            format!("{layer_id}.show"),
        )));
    }
    if span[1] < duration {
        layer.animations.push(Animation::Hide(visibility(
            "Hide",
            span[1],
            format!("{layer_id}.hide"),
        )));
    }
}

/// An older cut-out of the layer that this one replaces (`replacedCutOut`): a copy of the same
/// layer and output, not made for a move, under the same parent, and either keep or drop are
/// given (that cut-out mended) or an engine is (not "auto") and it was made with another one. A
/// second background over the same span replaces the first, which would hide it.
/// Never an outline.
struct Replaced {
    id: String,
    name: String,
    engine: String,
    /// keep or drop was given: the layer stays as it is and only plays the mended file.
    mended: bool,
}

fn replaced_cut_out(
    op: &Value,
    scene: &kino_schema::Scene,
    layer: &Layer,
    output: Output,
) -> Option<Replaced> {
    let engine = op
        .get("engine")
        .and_then(Value::as_str)
        .filter(|e| *e != "auto");
    let mended = op.get("keep").is_some() || op.get("drop").is_some();
    let spanned = ["at", "dur", "until"].iter().any(|k| op.get(k).is_some());
    let again = output == Output::Background && !spanned;
    if (engine.is_none() && !mended && !again) || output == Output::Outline {
        return None;
    }
    let text = |l: &Layer, key: &str| l.extra.get(key).and_then(Value::as_str).map(str::to_string);
    scene.layers.iter().find_map(|old| {
        let made_with = text(old, "cutoutEngine")?;
        let made_for = old.extra.get("cutoutFor").is_some_and(|v| {
            !(v.is_null() || v == &json!(false) || v == &json!("") || v == &json!(0))
        });
        (text(old, output.clip_field()).as_deref() == Some(layer.id.as_str())
            && !made_for
            && text(old, "cutoutOutput").as_deref().unwrap_or("subject") == output.name()
            && (mended
                || engine.is_some_and(|engine| engine != made_with)
                || again && visibility_points(old) == visibility_points(layer))
            && old.parent_id == layer.parent_id)
            .then(|| Replaced {
                id: old.id.clone(),
                name: old.name.clone(),
                engine: made_with,
                mended,
            })
    })
}

/// The kinds and times of a layer's own Show and Hide, to compare two layers' timing.
fn visibility_points(layer: &Layer) -> Vec<(bool, f64)> {
    layer
        .animations
        .iter()
        .filter_map(|a| match a {
            Animation::Show(v) => Some((true, v.start)),
            Animation::Hide(v) => Some((false, v.start)),
            _ => None,
        })
        .collect()
}

/// The new copy takes the replaced cut-out's place in the stack and its ID; with no span given it
/// shows when the old one did (its own Show and Hide). Returns whether that timing was kept, or
/// None when either layer is missing (nothing moved). A `mended` cut-out keeps all of its own
/// layer: its place, look and moves.
fn take_place(
    doc: &mut Document,
    scene_id: &str,
    copy_id: &str,
    old_id: &str,
    span: bool,
    mended: bool,
) -> Option<bool> {
    let scene = doc.scenes.iter_mut().find(|s| s.id == scene_id)?;
    let at = scene.layers.iter().position(|l| l.id == copy_id)?;
    let mut copy = scene.layers.remove(at);
    let Some(old_at) = scene.layers.iter().position(|l| l.id == old_id) else {
        scene.layers.insert(at, copy);
        return None;
    };
    if mended {
        return Some(false);
    }
    let old = &scene.layers[old_at];
    let kept = !span && visibility_points(old) != visibility_points(&copy);
    if kept {
        copy.animations
            .retain(|a| !matches!(a, Animation::Show(_) | Animation::Hide(_)));
        copy.animations.extend(
            old.animations
                .iter()
                .filter(|a| matches!(a, Animation::Show(_) | Animation::Hide(_)))
                .cloned(),
        );
    }
    copy.id = old_id.to_string();
    scene.layers[old_at] = copy;
    Some(kept)
}

/// What the receipt says about the copy's own timing (`showsReport`): "shows a-b s".
fn shows_report(doc: &Document, scene_id: &str, layer_id: &str) -> Option<String> {
    let scene = doc.scenes.iter().find(|s| s.id == scene_id)?;
    let layer = scene.layers.iter().find(|l| l.id == layer_id)?;
    let spans = shown_spans(layer, scene.duration);
    let first = spans.first()?;
    Some(if spans.len() > 1 {
        format!(
            "shows {}-{} s (and {} more span{})",
            first[0],
            first[1],
            spans.len() - 1,
            if spans.len() == 2 { "" } else { "s" }
        )
    } else {
        format!("shows {}-{} s", first[0], first[1])
    })
}

/// points and exclude: 1 to 8 [x, y] in % of the clip's own picture (`checkPoints`).
fn check_points(name: &str, value: &Value) -> Result<Vec<[f64; 2]>, String> {
    let read = || -> Option<Vec<[f64; 2]>> {
        let items = value.as_array()?;
        if items.is_empty() || items.len() > 8 {
            return None;
        }
        items
            .iter()
            .map(|item| {
                let pair = item.as_array().filter(|p| p.len() == 2)?;
                let part = |v: &Value| v.as_f64().filter(|n| (0.0..=100.0).contains(n));
                Some([part(&pair[0])?, part(&pair[1])?])
            })
            .collect()
    };
    read().ok_or_else(|| {
        format!(
            "{name} must be 1 to 8 points [x, y] in % of the clip's own picture (0 to 100, from its top left; look mode:\"source\" shows the grid), not {value}."
        )
    })
}

/// A place and the scene seconds [from, to] it is for (None: all of them).
type TimedArea = (Area, Option<[f64; 2]>);

/// keep and drop: what belongs to the subject and what does not, each a point [x, y] or a box
/// [x, y, w, h] in % of the clip's own picture, alone or as {point|box, from?, to?} with scene
/// seconds.
fn read_marks(name: &str, value: &Value) -> Result<Vec<TimedArea>, String> {
    let area = |v: &Value| -> Option<Area> {
        let part = |v: &Value| v.as_f64().filter(|n| (0.0..=100.0).contains(n));
        let n: Vec<f64> = v.as_array()?.iter().map(part).collect::<Option<_>>()?;
        match n[..] {
            [x, y] => Some(Area::Point([x, y])),
            [x, y, w, h] if w > 0.0 && h > 0.0 && x + w <= 100.5 && y + h <= 100.5 => {
                Some(Area::Box([x, y, w, h]))
            }
            _ => None,
        }
    };
    let read = |item: &Value| -> Option<TimedArea> {
        let Some(obj) = item.as_object() else {
            return Some((area(item)?, None));
        };
        if obj
            .keys()
            .any(|k| !["point", "box", "from", "to"].contains(&k.as_str()))
        {
            return None;
        }
        let place = match (obj.get("point"), obj.get("box")) {
            (Some(p), None) => area(p).filter(|a| matches!(a, Area::Point(_)))?,
            (None, Some(b)) => area(b).filter(|a| matches!(a, Area::Box(_)))?,
            _ => return None,
        };
        let second = |key: &str, other: f64| match obj.get(key) {
            Some(v) => v.as_f64().filter(|n| (0.0..=86400.0).contains(n)),
            None => Some(other),
        };
        let (from, to) = (second("from", 0.0)?, second("to", 86400.0)?);
        let timed = obj.contains_key("from") || obj.contains_key("to");
        (from <= to).then_some((place, timed.then_some([from, to])))
    };
    value
        .as_array()
        .filter(|items| items.len() <= MAX_MARKS)
        .and_then(|items| items.iter().map(read).collect())
        .ok_or_else(|| {
            format!(
                "{name} must be a list of up to {MAX_MARKS} places in % of the clip's own picture (look mode:\"source\" shows the grid): a point [x, y], a box [x, y, w, h], or {{\"box\": [x, y, w, h], \"from\": 1.2, \"to\": 1.6}} (point works too; scene seconds), not {value}."
            )
        })
}

fn number_in(obj: &Map<String, Value>, key: &str, low: f64, high: f64) -> Option<bool> {
    obj.get(key)
        .map(|v| v.as_f64().is_some_and(|n| n >= low && n <= high))
}

/// `#rgb` or `#rrggbb`: a color with no alpha.
pub(crate) fn is_hex(value: &str) -> bool {
    matches!(value.len(), 4 | 7) && hex_rgba(value).is_some()
}

/// Checks the fields, resolves above and behind, and names
/// the new layer so later ops of the same edit can use it.
pub fn prepare(obj: &mut Map<String, Value>, resolver: &mut RefResolver) -> Result<(), String> {
    let unknown: Vec<&String> = obj
        .keys()
        .filter(|k| !FIELDS.contains(&k.as_str()))
        .collect();
    if let Some(first) = unknown.first() {
        return Err(format!(
            "cut_out has no field \"{first}\". It takes layer, output, engine, grow, feather, color, invert, points, exclude, time, keep, drop, above, behind, name, refine, fillHoles, openEdges, edge, at, dur, until, for output \"outline\" width, step and detail, and for engine \"color\" keepInside."
        ));
    }
    if obj.get("engine").and_then(Value::as_str) == Some("color") {
        // above and behind name layers: the color engine refuses them by their own names.
        for (field, named) in [("above", "referenceId"), ("behind", "behindText")] {
            if let Some(value) = obj.remove(field) {
                obj.insert(named.into(), value);
            }
        }
        return crate::cutout_clear::check(obj);
    }
    let output = obj
        .get("output")
        .and_then(Value::as_str)
        .unwrap_or("subject")
        .to_string();
    if !OUTPUTS.contains(&output.as_str()) {
        return Err(format!(
            "output must be \"subject\", \"background\", \"silhouette\", \"matte\" or \"outline\", not {}.",
            obj["output"]
        ));
    }
    if let Some(points) = obj.get("points") {
        check_points("points", points)?;
        if obj.get("engine").and_then(Value::as_str) == Some("person") {
            return Err("points pick among the objects the subject engine finds; leave engine out or send engine:\"subject\".".into());
        }
    }
    for field in ["exclude", "time"] {
        if obj.contains_key(field) && !obj.contains_key("points") {
            return Err(format!(
                "{field} goes with points: points name the objects to keep, exclude the ones to drop and time the moment they are pointed at."
            ));
        }
    }
    if let Some(exclude) = obj.get("exclude") {
        check_points("exclude", exclude)?;
    }
    if number_in(obj, "time", 0.0, 86400.0) == Some(false) {
        return Err(format!(
            "time must be seconds into the clip's file (0 or more) where points are measured, not {}.",
            obj["time"]
        ));
    }
    for field in ["keep", "drop"] {
        let Some(marks) = obj.get(field) else {
            continue;
        };
        read_marks(field, marks)?;
        if output == "outline" {
            return Err(format!(
                "{field} does not apply to output \"outline\": it traces only the largest shape."
            ));
        }
    }
    check_span(obj)?;
    // outline: a path layer of the matte's own edge: width is its stroke in px, step the frames
    // between traced shapes, detail the points of each shape.
    for (field, low, high, whole) in [
        ("width", 0.5, 200.0, false),
        ("step", 1.0, 60.0, true),
        ("detail", 24.0, 600.0, true),
    ] {
        let Some(value) = obj.get(field) else {
            continue;
        };
        if output != "outline" {
            return Err(format!(
                "{field} is for output \"outline\" (the subject's outline as a vector path)."
            ));
        }
        if !value
            .as_f64()
            .is_some_and(|n| n >= low && n <= high && (!whole || n.fract() == 0.0))
        {
            return Err(format!(
                "{field} must be {} from {low} to {high}, not {value}.",
                if whole { "a whole number" } else { "a number" }
            ));
        }
    }
    if output == "outline" {
        for field in ["grow", "feather", "invert", "openEdges", "edge"] {
            if obj.contains_key(field) {
                return Err(format!(
                    "{field} does not apply to output \"outline\": it traces the matte's own edge (refine and fillHoles clean that edge first)."
                ));
            }
        }
    }
    if output == "background" {
        for field in ["feather", "openEdges", "edge", "forMove"] {
            if obj.contains_key(field) {
                return Err(format!(
                    "{field} does not apply to output \"background\": it fills all the subject covers (grow takes more around it, keep a box such as its shadow)."
                ));
            }
        }
    }
    if obj.contains_key("keepInside") {
        return Err(
            "keepInside is for engine \"color\" (clearing an image's flat background).".into(),
        );
    }
    if let Some(engine) = obj.get("engine")
        && !engine.as_str().is_some_and(|e| ENGINES.contains(&e))
    {
        return Err(format!(
            "engine must be \"auto\", \"subject\", \"person\" or \"color\", not {engine}."
        ));
    }
    if let Some(edge) = obj.get("edge")
        && !edge
            .as_str()
            .is_some_and(|e| ["auto", "crisp", "soft"].contains(&e))
    {
        return Err(format!(
            "edge must be \"auto\" (default for a subject), \"crisp\" or \"soft\", not {edge}."
        ));
    }
    if let Some(refine) = obj.get("refine")
        && !(refine.is_boolean() || refine.as_f64().is_some_and(|r| (0.0..=40.0).contains(&r)))
    {
        return Err(format!(
            "refine must be true (default: the edge smoothed along the picture's own edges), false (Vision's edge as found) or a radius from 0 to 40 pixels, not {refine}."
        ));
    }
    if obj.get("fillHoles").is_some_and(|v| !v.is_boolean()) {
        return Err(
            "fillHoles must be true (default: small holes inside the subject are filled) or false."
                .into(),
        );
    }
    if let Some(open) = obj.get("openEdges")
        && !(open
            .as_str()
            .is_some_and(|o| ["fade", "keep", "extend"].contains(&o))
            || open.as_f64().is_some_and(|n| (0.0..=400.0).contains(&n)))
    {
        return Err(format!(
            "openEdges must be \"extend\" (a subject's default), \"fade\" (a silhouette's or matte's default), \"keep\" or a fade width from 0 to 400 pixels, not {open}."
        ));
    }
    if number_in(obj, "grow", -100.0, 100.0) == Some(false) {
        return Err(
            "grow must be a number of pixels from -100 to 100 (positive makes the subject bigger)."
                .into(),
        );
    }
    if number_in(obj, "feather", 0.0, 200.0) == Some(false) {
        return Err(
            "feather must be a number of pixels from 0 to 200 (how wide the soft edge is).".into(),
        );
    }
    if let Some(color) = obj.get("color") {
        if output != "silhouette" && output != "outline" {
            return Err("color is the color of output \"silhouette\" or \"outline\"; the subject keeps its own colors and a matte is white on black.".into());
        }
        if !color.as_str().is_some_and(is_hex) {
            return Err(format!(
                "color must be an opaque hex color such as \"#ffffff\", not {color} (fade the layer with opacity)."
            ));
        }
    }
    if let Some(invert) = obj.get("invert") {
        if output != "matte" {
            return Err("invert is for output \"matte\" (black subject on white, so a mask shows everything but the subject).".into());
        }
        if !invert.is_boolean() {
            return Err(format!("invert must be true or false, not {invert}."));
        }
    }
    let Some(layer_id) = obj
        .get("layerId")
        .and_then(Value::as_str)
        .map(str::to_string)
    else {
        return Err(
            "cut_out needs layer: the video or image layer whose subject to cut out.".into(),
        );
    };
    // above: the layer the copy goes above; behind: the text that goes behind the subject.
    for (field, behind) in [("above", false), ("behind", true)] {
        let Some(raw) = obj.remove(field) else {
            continue;
        };
        if obj.contains_key("referenceId") {
            return Err("cut_out takes above or behind, not both.".into());
        }
        let raw = raw
            .as_str()
            .ok_or_else(|| format!("{field} names a layer of this scene."))?
            .to_string();
        let id = resolver
            .resolve(&raw, RefKind::Layer)
            .map_err(|e| e.message)?;
        obj.insert("referenceId".into(), json!(id));
        if behind {
            if output != "subject" {
                return Err("behind puts a layer behind the subject, so it takes output \"subject\" (the default).".into());
            }
            obj.insert("behindText".into(), json!(true));
        }
    }
    let layer_name = resolver
        .layer_name(&layer_id)
        .unwrap_or(&layer_id)
        .to_string();
    let base = strip_extension(&layer_name);
    // A copy that replaces another engine's cut-out (`replacedCutOut`, found in apply) takes its
    // name unless one is given here.
    if obj.contains_key("name") {
        obj.insert("cutoutNamed".into(), json!(true));
    }
    let name = match obj.remove("name") {
        None => format!("{base}-{output}"),
        Some(Value::String(n)) if !n.trim().is_empty() && n.chars().count() <= 200 => n,
        Some(_) => {
            return Err("name must be a name of 1 to 200 characters for the new layer.".into());
        }
    };
    let name: String = name.chars().take(200).collect();
    let id = uuid::Uuid::new_v4().to_string();
    if let Some(scene) = obj.get("sceneId").and_then(Value::as_str) {
        resolver.declare_layer(id.clone(), scene.to_string(), name.clone());
    }
    obj.insert("cutoutName".into(), json!(name));
    obj.insert("cutoutId".into(), json!(id));
    Ok(())
}

/// A layer or file name without a picture or video extension.
fn strip_extension(name: &str) -> &str {
    let lower = name.to_ascii_lowercase();
    for ext in [
        ".mp4", ".webm", ".mov", ".png", ".jpg", ".jpeg", ".webp", ".gif",
    ] {
        if lower.ends_with(ext) && name.len() > ext.len() {
            return &name[..name.len() - ext.len()];
        }
    }
    name
}

/// A library file name without its extension (`mediaBaseName`).
pub(crate) fn base_name(name: &str) -> &str {
    match name.rsplit_once('.') {
        Some((base, ext)) if !base.is_empty() && ext.len() <= 5 => base,
        _ => name,
    }
}

pub(crate) fn label(layer: &Layer) -> &str {
    if layer.name.is_empty() {
        &layer.id
    } else {
        &layer.name
    }
}

/// The size Vision is given: the picture's own, at most ANALYSIS_SIDE long, even.
fn analysis_size(width: u32, height: u32) -> (usize, usize) {
    let scale = (ANALYSIS_SIDE / f64::from(width.max(height))).min(1.0);
    let even = |v: u32| (2.0 * (f64::from(v) * scale / 2.0).round()).max(2.0) as usize;
    (even(width), even(height))
}

#[derive(Clone, Copy, PartialEq)]
enum Output {
    Subject,
    /// The clip without its subject (`clean_background`).
    Background,
    Silhouette,
    Matte,
    /// The matte's edge, traced here every `step` frames (no file is made).
    Outline,
}

impl Output {
    fn named(name: Option<&str>) -> Self {
        match name {
            Some("background") => Self::Background,
            Some("silhouette") => Self::Silhouette,
            Some("matte") => Self::Matte,
            Some("outline") => Self::Outline,
            _ => Self::Subject,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Subject => "subject",
            Self::Background => "background",
            Self::Silhouette => "silhouette",
            Self::Matte => "matte",
            Self::Outline => "outline",
        }
    }

    /// The copy's field that names its clip. A background is a whole picture, not a subject: it
    /// has its own, so nothing that looks for a cut-out takes it for one.
    fn clip_field(self) -> &'static str {
        match self {
            Self::Background => BACKGROUND_OF,
            _ => "cutoutOf",
        }
    }
}

/// One traced frame: its index and its points (None: no subject there).
type TracedFrame = (usize, Option<Vec<[f64; 2]>>);

/// One cut-out run: where, how big and what to make.
struct Job {
    helper: PathBuf,
    source: PathBuf,
    target: PathBuf,
    video: bool,
    size: (usize, usize),
    fps: f64,
    /// About how many frames are cut out (the plate samples every total / 24th).
    total: usize,
    /// The frames [first, end) of the clip to cut out; the file shows nothing at other times, so
    /// it keeps the clip's own length (`clip_frames`) and timing (`placed_part`).
    range: Option<(usize, usize)>,
    clip_frames: usize,
    /// The clip's frames another shot starts at.
    cuts: Vec<usize>,
    /// A frame of the shot the figure is in. None: it is looked for in every shot.
    figure: Option<usize>,
    engine: &'static str,
    output: Output,
    grow: f64,
    feather: f64,
    open_edges: f64,
    crisp: bool,
    refine: f64,
    holes: f64,
    color: [u8; 3],
    invert: bool,
    /// Outline: a shape every this many frames, of at most this many points.
    step: usize,
    points: usize,
    /// points: keep only the objects pointed at.
    pick: Option<Pick>,
    /// keep and drop, in the clip's frames.
    marks: Vec<Mark>,
    /// Where Vision's mattes of this clip are kept.
    kept_mattes: Option<KeptMattes>,
    /// Background: the data folder whose model paints what no frame shows, or why none does.
    painter: Result<PathBuf, String>,
    /// Frames Vision has given back so far (the still-running answer's share done).
    progress: Arc<AtomicUsize>,
}

/// One sampled frame of a run: its index, the subject's box and its shape [cover, straight].
type BoxRow = (usize, Option<[f64; 4]>, Option<[f64; 2]>);

/// What a run found: frames, empty frames, the see-through share, the boxes it sampled and, for
/// an outline, the traced shapes (at `outline_size`).
struct Made {
    frames: usize,
    empty: usize,
    /// Frames given a neighbor's shape, and frames the file still shows nothing in.
    held: usize,
    blank: usize,
    /// The clip's frames of the shots the figure is not in: nothing is shown there.
    left: Vec<[usize; 2]>,
    /// points: what was picked (`picked`: frame, objects, lost and weak spans in file seconds).
    picked: Option<Value>,
    /// What was mended and what may still look wrong (`repairs_facts`).
    repairs: Value,
    /// Background: how the subject's place was filled (`filled_facts`).
    filled: Value,
    soft: f64,
    /// Every 4th frame of the file: its index, the subject's box and its shape [cover, straight].
    boxes: Vec<BoxRow>,
    outline: Vec<TracedFrame>,
    outline_size: (usize, usize),
}

/// A matte's box and, read at 160 px on its long side, its shape (`matteBoxes`).
fn box_and_shape(matte: &[u8], w: usize, h: usize) -> (Option<[f64; 4]>, Option<[f64; 2]>) {
    let found = matte_box(matte, w, h);
    let shape = found.and_then(|_| {
        let (sw, sh) = shape_size(w, h);
        let small = crate::cutout_outline::shrink(matte, w, h, sw, sh);
        matte_shape(&small, sw, sh, 128)
    });
    (found, shape)
}

fn drain(child: &mut Child) -> std::thread::JoinHandle<String> {
    let stderr = child.stderr.take();
    std::thread::spawn(move || {
        let mut text = String::new();
        if let Some(mut err) = stderr {
            let _ = err.read_to_string(&mut text);
        }
        text
    })
}

fn tail(text: &str) -> String {
    let chars: Vec<char> = text.trim().chars().collect();
    chars[chars.len().saturating_sub(300)..].iter().collect()
}

/// Fills `buf` from `from`; false at a clean end of stream.
fn read_frame(from: &mut impl Read, buf: &mut [u8]) -> Result<bool, String> {
    let mut filled = 0;
    while filled < buf.len() {
        match from.read(&mut buf[filled..]) {
            Ok(0) if filled == 0 => return Ok(false),
            Ok(0) => return Err("a frame was cut short".into()),
            Ok(n) => filled += n,
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => {}
            Err(e) => return Err(e.to_string()),
        }
    }
    Ok(true)
}

/// The color's red, green and blue; white when it is no color.
pub(crate) fn hex_color(value: &str) -> [u8; 3] {
    let [r, g, b, _] = hex_rgba(value).unwrap_or([255; 4]);
    [r, g, b]
}

fn ffmpeg() -> Command {
    let mut cmd = Command::new(kino_render_gpu::FfmpegPipeConfig::default().ffmpeg_path);
    cmd.args(["-hide_banner", "-nostdin", "-v", "error"]);
    cmd
}

/// FFmpeg decodes the picture or clip to BGRA at the analysis size, the helper finds the matte of
/// each frame, the matte is cleaned, steadied and finished here, and a second FFmpeg encodes the
/// result. Each frame goes straight through; nothing is decoded twice.
/// Whether a clip is drawn footage (`looksDrawn`): its first 48 frames at 96x54 gray hold
/// drawings between moves. A failed read counts as not drawn, so the edge stays soft.
async fn looks_drawn(source: &std::path::Path) -> bool {
    let mut cmd = ffmpeg();
    cmd.arg("-i").arg(source).args([
        "-map",
        "0:V:0",
        "-an",
        "-sn",
        "-dn",
        "-frames:v",
        "48",
        "-vf",
        "scale=96:54:flags=area",
        "-f",
        "rawvideo",
        "-pix_fmt",
        "gray",
        "pipe:1",
    ]);
    let read = tokio::task::spawn_blocking(move || cmd.stderr(Stdio::null()).output()).await;
    match read {
        Ok(Ok(out)) if out.status.success() => {
            crate::cutout_matte::held_share(&out.stdout, 96 * 54) >= crate::cutout_matte::DRAWN_HELD
        }
        _ => false,
    }
}

/// Seconds decoded before a part of the clip, so a picture held over its start is seen.
const SEEK_LEAD: f64 = 1.0;

/// Gives FFmpeg the clip, from a little before the part to read, and returns the filter that
/// counts its frames from the file's start and passes on only that part.
fn clip_input(cmd: &mut Command, job: &Job, part: Option<(usize, usize)>) -> String {
    let Some((first, end)) = part else {
        cmd.arg("-i").arg(&job.source);
        return format!("fps=fps={}:round=near", job.fps);
    };
    // A whole number of frames is skipped, so frame n of what is left is frame n + skip.
    let skip = first.saturating_sub((SEEK_LEAD * job.fps).ceil() as usize);
    if skip > 0 {
        cmd.arg("-ss").arg(format!("{:.6}", skip as f64 / job.fps));
    }
    cmd.arg("-i").arg(&job.source);
    format!(
        "fps=fps={}:round=near:start_time=0,trim=start_frame={}:end_frame={},setpts=PTS-STARTPTS",
        job.fps,
        first - skip,
        end - skip
    )
}

/// The FFmpeg that decodes the picture or clip (or the part to cut out) to BGRA at the analysis
/// size. Its constant-rate raw output starts at the file's start, so a clip whose picture starts
/// later (sound first) gets copies of its first picture until then: frame k is file second
/// k / fps, and the cut-out lines up with the clip from frame 0.
fn decoder(job: &Job) -> Result<Child, String> {
    let (w, h) = job.size;
    let mut decode_cmd = ffmpeg();
    let scale = format!("scale={w}:{h}:flags=area,format=bgra");
    if job.video {
        let frames = clip_input(&mut decode_cmd, job, job.range);
        decode_cmd
            .args(["-map", "0:V:0", "-an", "-sn", "-dn", "-vf"])
            .arg(format!("{frames},{scale}"));
    } else {
        decode_cmd.arg("-i").arg(&job.source);
        decode_cmd.args(["-frames:v", "1", "-vf"]).arg(scale);
    }
    decode_cmd.args(["-f", "rawvideo", "-pix_fmt", "bgra", "pipe:1"]);
    decode_cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFmpeg did not start: {e}"))
}

/// The kino-cutout helper at the analysis size (`--instances`: a label plane after each matte).
fn vision(job: &Job, instances: bool) -> Result<Child, String> {
    let (w, h) = job.size;
    let mut cmd = Command::new(&job.helper);
    cmd.args(["--width", &w.to_string(), "--height", &h.to_string()])
        .args(["--engine", job.engine]);
    if instances {
        cmd.arg("--instances");
    }
    cmd.stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("The kino-cutout helper did not start: {e}"))
}

/// The file that keeps the mattes Vision found for a part of a clip:
/// `cache/cutout-mattes/<key>-<first>-<end>.mattes`, the key made from the clip's file, the
/// helper, the engine, the size and the pick. It holds a line of JSON (the pick's report) and then
/// each frame's packed matte with its length in front.
struct KeptMattes {
    dir: PathBuf,
    key: String,
    range: (usize, usize),
}

impl KeptMattes {
    fn new(
        svc: &AgentService,
        settings: &Value,
        source: &Source,
        range: Option<(usize, usize)>,
    ) -> Self {
        Self {
            dir: svc.config().data_dir.join("cache").join("cutout-mattes"),
            key: cache_key(&json!([
                1,
                settings["file"],
                settings["helper"],
                settings["macOS"],
                settings["engine"],
                settings["pick"],
                source.size,
                source.fps,
            ])),
            range: range.unwrap_or((0, source.frames)),
        }
    }

    /// The kept mattes that hold this part, read as a pick's second pass reads them.
    fn read(&self) -> Option<Picked> {
        let (first, end) = self.range;
        let path = std::fs::read_dir(&self.dir)
            .ok()?
            .flatten()
            .find_map(|entry| {
                let file = entry.file_name().into_string().ok()?;
                let part = file.strip_suffix(".mattes")?.strip_prefix(&self.key)?;
                let (a, b) = part.strip_prefix('-')?.split_once('-')?;
                let (a, b) = (a.parse::<usize>().ok()?, b.parse::<usize>().ok()?);
                (a <= first && b >= end).then(|| (entry.path(), first - a))
            });
        let (path, skip) = path?;
        let bytes = std::fs::read(&path).ok()?;
        let line = bytes.iter().position(|b| *b == b'\n')?;
        let report: Value = serde_json::from_slice(&bytes[..line]).ok()?;
        let (mut frames, mut at) = (Vec::new(), line + 1);
        while at < bytes.len() {
            let size = u32::from_le_bytes(bytes.get(at..at + 4)?.try_into().ok()?) as usize;
            frames.push(bytes.get(at + 4..at + 4 + size)?.to_vec());
            at += 4 + size;
        }
        if frames.len() <= skip {
            return None;
        }
        frames.drain(..skip);
        frames.truncate(end - first);
        // Used again: it is the last to go.
        let _ =
            std::fs::File::open(&path).and_then(|f| f.set_modified(std::time::SystemTime::now()));
        Some(Picked {
            first,
            frames,
            report: Some(report),
            ..Default::default()
        })
    }

    fn write(&self, frames: &[Vec<u8>], report: &Value) {
        let mut bytes = format!("{report}\n").into_bytes();
        for frame in frames {
            bytes.extend((frame.len() as u32).to_le_bytes());
            bytes.extend(frame);
        }
        let (first, end) = self.range;
        let name = format!("{}-{first}-{end}.mattes", self.key);
        let _ = kino_store::atomic::write_atomic_fast(
            &self.dir.join(name),
            &bytes,
            kino_store::atomic::FILE_MODE,
        );
        prune_bytes(&self.dir, MAX_KEPT_MATTES);
    }
}

/// Deletes the oldest files of `dir` past `most` bytes.
fn prune_bytes(dir: &Path, most: u64) {
    let mut files: Vec<(std::time::SystemTime, u64, PathBuf)> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| {
            let meta = e.metadata().ok()?;
            Some((meta.modified().ok()?, meta.len(), e.path()))
        })
        .collect();
    files.sort();
    let mut left = most;
    for (_, size, path) in files.iter().rev() {
        match left.checked_sub(*size) {
            Some(rest) => left = rest,
            None => {
                left = 0;
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

/// The packed matte of every frame of a pass over the clip: with every object's labels and what
/// to keep in each (a pick), or the kept mattes alone (`KeptMattes`, no `keeps`).
#[derive(Default)]
struct Picked {
    /// The clip's frame that `frames` starts at.
    first: usize,
    frames: Vec<Vec<u8>>,
    /// The pick's words, kept with the mattes.
    report: Option<Value>,
    keeps: Vec<crate::cutout_pick::Keep>,
    at: usize,
    objects: usize,
    lost: Vec<[usize; 2]>,
    weak: Vec<[usize; 2]>,
}

impl Picked {
    /// The matte of one frame, or None past the last.
    fn matte(&self, index: usize, pixels: usize, unpacked: &mut Vec<u8>) -> Option<Vec<u8>> {
        crate::cutout_pick::unpack(self.frames.get(index)?, unpacked);
        Some(match self.keeps.get(index) {
            Some(keep) => {
                crate::cutout_pick::keep_labels(&unpacked[..pixels], &unpacked[pixels..], keep)
            }
            None => unpacked[..pixels].to_vec(),
        })
    }

    /// The matte of everyone who was not picked, of the frame `matte` just unpacked. None where
    /// nothing was picked or Vision found no one.
    fn others(&self, index: usize, pixels: usize, unpacked: &[u8]) -> Option<Vec<u8>> {
        let (matte, rest) = unpacked.split_at_checked(pixels)?;
        let others = match self.keeps.get(index) {
            Some(keep) => crate::cutout_pick::other_objects(matte, rest, keep),
            None => rest.to_vec(),
        };
        (others.len() == pixels && !(is_empty(matte) && is_empty(&others))).then_some(others)
    }

    /// The frame as it is kept for the next cut-out: the picked objects, then the others.
    fn packed(&self, index: usize, pixels: usize) -> Vec<u8> {
        let mut unpacked = Vec::new();
        let mut planes = self.matte(index, pixels, &mut unpacked).unwrap_or_default();
        planes.extend(self.others(index, pixels, &unpacked).unwrap_or_default());
        crate::cutout_pick::pack(&planes)
    }

    /// What the receipt says of a pick: the frame, the objects, and the lost and weak spans in
    /// file seconds.
    fn report(&self, fps: f64) -> Value {
        if let Some(report) = &self.report {
            return report.clone();
        }
        let seconds = |runs: &[[usize; 2]]| -> Vec<[f64; 2]> {
            runs.iter()
                .take(MAX_SPANS)
                .map(|run| run.map(|frame| round((self.first + frame) as f64 / fps, 3)))
                .collect()
        };
        let more =
            self.lost.len().saturating_sub(MAX_SPANS) + self.weak.len().saturating_sub(MAX_SPANS);
        let mut report = json!({
            "frame": self.first + self.at, "objects": self.objects, "lost": seconds(&self.lost), "weak": seconds(&self.weak),
        });
        if more > 0 {
            report["moreSpans"] = json!(more);
        }
        report
    }
}

/// The most bytes a pick keeps of its packed frames between its two passes.
const MAX_PICKED_BYTES: usize = 512 << 20;
/// The most lost or weak spans a pick's receipt lists.
const MAX_SPANS: usize = 12;

/// cut_out points, the first pass (`analyzePicked`): Vision's matte and instance labels of every
/// frame, packed, and each frame's labels on a small grid; then the pointed objects are followed
/// through the frames. The second pass (run_cutout) decodes the pictures again and keeps only
/// them.
fn find_instances(job: &Job, pick: &Pick) -> Result<Picked, String> {
    use crate::cutout_pick::{follow_picked, follow_report, grid_labels, grid_step, pack};
    let (w, h) = job.size;
    let mut decode = decoder(job)?;
    let decode_err = drain(&mut decode);
    let mut helper = vision(job, true)?;
    let helper_err = drain(&mut helper);
    let mut decoded = decode.stdout.take().ok_or("FFmpeg gave no output.")?;
    let mut to_helper = helper
        .stdin
        .take()
        .ok_or("The kino-cutout helper took no input.")?;
    let writer = std::thread::spawn(move || {
        let mut buf = vec![0u8; w * h * 4];
        while let Ok(true) = read_frame(&mut decoded, &mut buf) {
            if to_helper.write_all(&buf).is_err() {
                break;
            }
        }
    });
    let mut from_helper = helper
        .stdout
        .take()
        .ok_or("The kino-cutout helper gave no output.")?;
    let step = grid_step(w, h);
    let first = job.range.map_or(0, |(first, _)| first);
    let wanted = if job.video {
        ((pick.time * job.fps).round().max(0.0) as usize).saturating_sub(first)
    } else {
        0
    };
    let (mut frames, mut grids) = (Vec::new(), Vec::new());
    let (mut picked, mut bytes) = (None, 0usize);
    let mut last_labels = Vec::new();
    let mut buf = vec![0u8; w * h * 2];
    let mut failure = None;
    loop {
        match read_frame(&mut from_helper, &mut buf) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                failure = Some(format!("kino-cutout: {e}"));
                break;
            }
        }
        let labels = &buf[w * h..];
        if grids.len() == wanted {
            picked = Some(crate::cutout_pick::picked_labels(
                labels,
                w,
                h,
                &pick.points,
                &pick.exclude,
            ));
        }
        grids.push(grid_labels(labels, w, h, step));
        let packed = pack(&buf);
        bytes += packed.len();
        frames.push(packed);
        if bytes > MAX_PICKED_BYTES {
            failure = Some(format!(
                "points: the clip is too long to follow the picked objects through ({} frames held {} MB); trim it or import a shorter piece.",
                frames.len(),
                MAX_PICKED_BYTES >> 20
            ));
            break;
        }
        last_labels.clear();
        last_labels.extend_from_slice(labels);
    }
    drop(from_helper);
    if failure.is_some() {
        let _ = helper.kill();
        let _ = decode.kill();
    }
    let _ = writer.join();
    let helper_status = helper.wait().map_err(|e| e.to_string())?;
    let decode_status = decode.wait().map_err(|e| e.to_string())?;
    let helper_text = helper_err.join().unwrap_or_default();
    let decode_text = decode_err.join().unwrap_or_default();
    if let Some(e) = failure {
        return Err(e);
    }
    if !helper_status.success() {
        return Err(format!("kino-cutout failed: {}", tail(&helper_text)));
    }
    if !decode_status.success() {
        return Err(format!(
            "FFmpeg could not read the file: {}",
            tail(&decode_text)
        ));
    }
    if grids.is_empty() {
        return Err("The file has no picture to cut out.".into());
    }
    // A time past the last frame picks on the last one.
    let at = wanted.min(grids.len() - 1);
    let keep = picked.unwrap_or_else(|| {
        crate::cutout_pick::picked_labels(&last_labels, w, h, &pick.points, &pick.exclude)
    });
    if keep.is_empty() {
        let at_seconds = if job.video {
            (first + at) as f64 / job.fps
        } else {
            0.0
        };
        let fmt = |n: f64| round(n, 2).to_string();
        let points: Vec<String> = pick
            .points
            .iter()
            .map(|[x, y]| format!("[{},{}]", fmt(*x), fmt(*y)))
            .collect();
        return Err(format!(
            "Apple Vision found no object under points {}{} at {} s. Point at an object (look mode:\"source\" shows the picture), or leave points out to keep every object.",
            points.join(", "),
            if pick.exclude.is_empty() {
                ""
            } else {
                " (after exclude)"
            },
            round(at_seconds, 2)
        ));
    }
    let keeps = follow_picked(&grids, at, &keep);
    let (lost, weak) = follow_report(&grids, &keeps, at, w.div_ceil(step));
    Ok(Picked {
        first,
        frames,
        report: None,
        keeps,
        at,
        objects: keep.len(),
        lost,
        weak,
    })
}

/// The receipt's words for a pick (`pickedReport`): what was kept, and the lost and weak spans of
/// the file with the scene seconds their first frames show at on the copy (seeAt, for look).
fn picked_note(picked: &Value, copy: Option<&Layer>) -> String {
    let spans = |key: &str| -> Vec<[f64; 2]> {
        serde_json::from_value(picked[key].clone()).unwrap_or_default()
    };
    let (lost, weak) = (spans("lost"), spans("weak"));
    let objects = picked["objects"].as_u64().unwrap_or(0);
    let mut note = format!(
        "; points kept {objects} object{} picked at frame {}",
        if objects == 1 { "" } else { "s" },
        picked["frame"].as_u64().unwrap_or(0)
    );
    let listed = |runs: &[[f64; 2]]| -> String {
        runs.iter()
            .map(|[a, b]| format!("{a}-{b}"))
            .collect::<Vec<_>>()
            .join(", ")
    };
    if !weak.is_empty() {
        note.push_str(&format!(
            "; it changes size or jumps in {} span(s) of the file ({} s): the follow may have switched objects there",
            weak.len(),
            listed(&weak)
        ));
    }
    if !lost.is_empty() {
        note.push_str(&format!(
            "; the picked object is lost in {} span(s) of the file ({} s)",
            lost.len(),
            listed(&lost)
        ));
    }
    let mut see_at: Vec<f64> = lost
        .iter()
        .chain(&weak)
        .filter_map(|[from, _]| {
            let time = kino_anim::playback::media_scene_time(copy?, from + 0.0005)?;
            Some((time * 100.0 - 1e-6).ceil() / 100.0)
        })
        .collect();
    see_at.sort_by(f64::total_cmp);
    see_at.dedup();
    if !see_at.is_empty() {
        let times: Vec<String> = see_at.iter().map(f64::to_string).collect();
        note.push_str(&format!("; look at scene {} s", times.join(", ")));
    }
    if let Some(more) = picked.get("moreSpans") {
        note.push_str(&format!(" ({more} more spans not listed)"));
    }
    note
}

/// The objects an agent pointed at: points and exclude in % of the picture, time in file seconds.
struct Pick {
    points: Vec<[f64; 2]>,
    exclude: Vec<[f64; 2]>,
    time: f64,
}

/// The empty background of a still shot for a subject clip's edge refiner (writeSubjectVideo's
/// step 1): up to 24 frames spread over the clip (every total / 24th), their mattes found and
/// cleaned as the clip's are (Vision, or a pick's kept objects), both made at most 384 px wide,
/// then the per-pixel median where no subject is. None when the background moves. With it comes
/// whether a subject was found in more than half of those frames.
fn build_plate(
    job: &Job,
    picked: Option<&Picked>,
    part: Option<(usize, usize)>,
) -> Result<(Option<Plate>, bool), String> {
    let (w, h) = job.size;
    // The part's first frame in the pick's frames.
    let skipped = part.map_or(0, |(from, _)| {
        from - job.range.map_or(0, |(first, _)| first)
    });
    let plate_w = w.min(PLATE_SIDE);
    let plate_h = 2usize.max((h as f64 * plate_w as f64 / w as f64).round() as usize);
    let total = part.map_or(job.total, |(from, end)| end - from);
    let every = 1usize.max(total / PLATE_FRAMES);
    let mut decode_cmd = ffmpeg();
    let frames = clip_input(&mut decode_cmd, job, part);
    decode_cmd
        .args(["-map", "0:V:0", "-an", "-sn", "-dn", "-vf"])
        .arg(format!(
            "{frames},select=not(mod(n\\,{every})),scale={w}:{h}:flags=area,format=bgra",
        ))
        .args([
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
            "-pix_fmt",
            "bgra",
            "pipe:1",
        ]);
    let mut decode = decode_cmd
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFmpeg did not start: {e}"))?;
    let decode_err = drain(&mut decode);
    let mut decoded = decode.stdout.take().ok_or("FFmpeg gave no output.")?;
    let mut builder = PlateBuilder::new(plate_w, plate_h);
    let (mut found, mut looked) = (0, 0);
    let mut yuv = Vec::new();
    let mut add = |picture: &[u8], matte: &[u8]| {
        let cleaned = clean_matte(matte, &luma_from_bgra(picture), w, h, job.refine, job.holes);
        yuv_from_bgra(picture, &mut yuv);
        let mut small = Vec::with_capacity(plate_w * plate_h * 3);
        for plane in yuv.chunks(w * h) {
            small.extend(crate::cutout_outline::shrink(plane, w, h, plate_w, plate_h));
        }
        let small_matte = crate::cutout_outline::shrink(&cleaned, w, h, plate_w, plate_h);
        found += usize::from(!is_empty(&small_matte));
        looked += 1;
        builder.add(&small, &small_matte);
    };
    let mut failure = None;
    if let Some(picked) = picked {
        // A pick's kept objects of each sampled frame.
        let (mut picture, mut unpacked) = (vec![0u8; w * h * 4], Vec::new());
        let mut index = 0;
        while index / every < PLATE_FRAMES {
            match read_frame(&mut decoded, &mut picture) {
                Ok(true) => {}
                Ok(false) => break,
                Err(e) => {
                    failure = Some(format!("FFmpeg: {e}"));
                    break;
                }
            }
            let Some(matte) = picked.matte(skipped + index, w * h, &mut unpacked) else {
                break;
            };
            add(&picture, &matte);
            index += every;
        }
    } else {
        let mut helper = vision(job, false)?;
        let helper_err = drain(&mut helper);
        let mut to_helper = helper
            .stdin
            .take()
            .ok_or("The kino-cutout helper took no input.")?;
        let mut from_helper = helper
            .stdout
            .take()
            .ok_or("The kino-cutout helper gave no output.")?;
        let (send, pictures) = channel::<Vec<u8>>();
        let writer = std::thread::spawn(move || {
            let mut buf = vec![0u8; w * h * 4];
            let mut sent = 0;
            while sent < PLATE_FRAMES {
                let Ok(true) = read_frame(&mut decoded, &mut buf) else {
                    break;
                };
                if send.send(buf.clone()).is_err() || to_helper.write_all(&buf).is_err() {
                    break;
                }
                sent += 1;
            }
        });
        let mut matte = vec![0u8; w * h];
        loop {
            match read_frame(&mut from_helper, &mut matte) {
                Ok(true) => {}
                Ok(false) => break,
                Err(e) => {
                    failure = Some(format!("kino-cutout: {e}"));
                    break;
                }
            }
            let Ok(picture) = pictures.recv() else {
                failure = Some("kino-cutout gave more mattes than frames.".into());
                break;
            };
            add(&picture, &matte);
        }
        drop(pictures);
        drop(from_helper);
        if failure.is_some() {
            let _ = helper.kill();
        }
        let _ = writer.join();
        let status = helper.wait().map_err(|e| e.to_string())?;
        let said = helper_err.join().unwrap_or_default();
        if failure.is_none() && !status.success() {
            failure = Some(format!("kino-cutout failed: {}", tail(&said)));
        }
    }
    // The sampled frames past the 24th are not read (the plate keeps 24): the decoder stops here.
    let _ = decode.kill();
    let _ = decode.wait();
    let _ = decode_err.join();
    if let Some(e) = failure {
        return Err(e);
    }
    Ok((builder.finish(), 2 * found > looked))
}

/// A shot the copy plays for less than this many seconds is the end of one cut off, not the one with
/// the figure.
const SHORT_SHOT: f64 = 0.4;

/// One shot of the part that is cut out: its frames [from, end), counted from the part's start.
struct Shot {
    from: usize,
    end: usize,
    /// Its empty background, for a subject clip's edges.
    plate: Option<Plate>,
    /// It is cut out. In a shot without the figure the matte takes whatever stands out there, so
    /// nothing is shown.
    shows: bool,
}

/// The shots of the part, each looked at by itself. The figure is in one of them (`Job::figure`), or
/// in the next one with a subject when nothing is found there; nothing tells for sure that another
/// shot shows it again, so the others stay empty. The person engine takes only people, never
/// scenery, so it works in every shot.
fn shots(job: &Job, picked: Option<&Picked>) -> Result<Vec<Shot>, String> {
    let subject = job.video && job.output == Output::Subject;
    let (first, end) = job.range.unwrap_or((0, job.clip_frames));
    let cuts: Vec<usize> = (job.cuts.iter().copied())
        .filter(|cut| job.video && *cut > first && *cut < end)
        .collect();
    let starts = std::iter::once(first).chain(cuts.iter().copied());
    let mut shots: Vec<Shot> = (starts.zip(cuts.iter().copied().chain([end])))
        .map(|(from, end)| Shot {
            from: from - first,
            end: end - first,
            plate: None,
            shows: job.figure.is_none() || cuts.is_empty(),
        })
        .collect();
    let part = |shot: &Shot| match cuts.is_empty() {
        true => job.range,
        false => Some((first + shot.from, first + shot.end)),
    };
    if let Some(figure) = job.figure.filter(|_| !cuts.is_empty()) {
        let at = figure.saturating_sub(first);
        let main = (shots.iter().position(|shot| at < shot.end)).unwrap_or(shots.len() - 1);
        let mut shown = main;
        for (k, shot) in shots.iter_mut().enumerate().skip(main) {
            let (plate, stays) = build_plate(job, picked, part(shot))?;
            if stays || k == main {
                shot.plate = plate.filter(|_| subject);
            }
            if stays {
                shown = k;
            }
            // A pick follows the object of its own shot.
            if stays || job.pick.is_some() {
                break;
            }
        }
        shots[shown].shows = true;
    } else if subject {
        for shot in &mut shots {
            shot.plate = build_plate(job, picked, part(shot))?.0;
        }
    }
    // The file may hold a frame more than its length says.
    shots.last_mut().expect("a shot").end = usize::MAX;
    Ok(shots)
}

/// How many frames of one cut-out are worked on side by side.
const SIDE_BY_SIDE: usize = 6;

/// A frame's matte and its picture (BGRA).
type Frame = (Vec<u8>, Vec<u8>);

/// What happens to the frames after Vision. Each frame's own work (its matte cleaned, its edge
/// keyed, finished and packed) runs side by side; what looks at the frames around it (steadied,
/// held, mended, filled, written) takes them in order.
struct Line<'a> {
    job: &'a Job,
    /// The part's first frame in the file.
    first: usize,
    /// The shot is cut out (`Shot::shows`).
    shows: bool,
    /// One for each frame side by side; none where the edge is not keyed.
    refiners: Vec<EdgeRefiner>,
    steadier: Steadier<Vec<u8>>,
    holder: Holder<Vec<u8>>,
    mender: Mender,
    backdrop: Option<Backdrop<'static>>,
    to_encoder: Option<ChildStdin>,
    made: Made,
    seen: usize,
    soft: usize,
    emitted: usize,
}

impl Line<'_> {
    /// Each shot by itself. A subject clip's edge is cleaned against the empty background of a
    /// still shot.
    fn start(&mut self, shot: &mut Shot) {
        let (w, h) = self.job.size;
        self.shows = shot.shows;
        self.refiners.clear();
        if self.job.video && self.job.output == Output::Subject {
            let plate = shot.plate.take();
            self.refiners = (0..SIDE_BY_SIDE)
                .map(|_| EdgeRefiner::new(w, h, plate.clone()))
                .collect();
        }
    }

    fn has_plate(&self) -> bool {
        self.refiners.first().is_some_and(EdgeRefiner::has_plate)
    }

    /// The refiner of each frame side by side, or none.
    fn hands(refiners: &mut [EdgeRefiner]) -> Vec<Option<&mut EdgeRefiner>> {
        let mut hands: Vec<_> = refiners.iter_mut().map(Some).collect();
        hands.resize_with(SIDE_BY_SIDE, || None);
        hands
    }

    /// The next frames of the shot, as Vision found them.
    fn take(&mut self, frames: Vec<Frame>) -> Result<(), String> {
        let (job, shows, (w, h)) = (self.job, self.shows, self.job.size);
        // Without a plate a hole is judged once every frame around it is known (`Mender`), so it
        // is not closed here.
        let holes = match self.has_plate() || job.output == Output::Outline {
            true => job.holes,
            false => 0.0,
        };
        let cleaned: Vec<Frame> = (frames.into_par_iter())
            .map(|(matte, picture)| {
                let cleaned = if shows {
                    let guide = luma_from_bgra(&picture);
                    clean_matte(&matte, &guide, w, h, job.refine, holes)
                } else {
                    vec![0u8; w * h]
                };
                (cleaned, picture)
            })
            .collect();
        let mut held = Vec::new();
        for (matte, picture) in cleaned {
            for (matte, picture) in self.steadier.push(matte, picture) {
                self.account(&matte);
                held.extend(self.holder.push(matte, picture));
            }
        }
        self.mend(held)
    }

    /// The shot is over: the frames still waiting come out.
    fn end(&mut self) -> Result<(), String> {
        let mut held = Vec::new();
        for (matte, picture) in self.steadier.finish() {
            self.account(&matte);
            held.extend(self.holder.push(matte, picture));
        }
        held.extend(self.holder.finish());
        self.made.held += self.holder.held;
        self.steadier = Steadier::new(self.job.size.0, self.job.size.1);
        self.holder = new_holder(self.job);
        self.mend(held)?;
        let rest = self.mender.cut();
        self.emit(rest)?;
        match (self.backdrop.as_mut(), self.to_encoder.as_mut()) {
            (Some(backdrop), Some(to)) => backdrop.shot_ends(to),
            _ => Ok(()),
        }
    }

    /// What Vision found, frame by frame in order (the receipt's counts, boxes and outline).
    fn account(&mut self, matte: &[u8]) {
        let (job, made, (w, h)) = (self.job, &mut self.made, self.job.size);
        let index = made.frames;
        made.frames += 1;
        job.progress.fetch_add(1, Ordering::Relaxed);
        if is_empty(matte) {
            made.empty += 1;
        }
        if index.is_multiple_of(8) {
            let (s, f) = soft_counts(matte);
            self.seen += s;
            self.soft += f;
        }
        // A file's boxes are read from the frames it shows (`emit`); an outline's from Vision's.
        if job.output == Output::Outline && index.is_multiple_of(BOX_STEP) {
            let (found, shape) = box_and_shape(matte, w, h);
            made.boxes.push((self.first + index, found, shape));
        }
        if job.output == Output::Outline && index.is_multiple_of(job.step) {
            let (ow, oh) = made.outline_size;
            let small = crate::cutout_outline::shrink(matte, w, h, ow, oh);
            let traced = crate::cutout_outline::trace_outline(&small, ow, oh, job.points);
            made.outline.push((self.first + index, traced));
        }
    }

    /// A subject clip's edge is keyed against the empty background (a held frame's own matte in
    /// and around its neighbor's when there is a plate). Holes and loose pieces are mended once
    /// the edge was keyed, a few frames later than it.
    fn mend(&mut self, held: Vec<HeldFrame<Vec<u8>>>) -> Result<(), String> {
        let (job, (w, h)) = (self.job, self.job.size);
        if job.output == Output::Outline {
            return Ok(());
        }
        let mut held = held.into_iter();
        loop {
            let some: Vec<_> = held.by_ref().take(SIDE_BY_SIDE).collect();
            if some.is_empty() {
                return Ok(());
            }
            let keyed: Vec<_> = (some.into_par_iter())
                .zip(Self::hands(&mut self.refiners))
                .map(|((matte, picture, own), refiner)| {
                    let Some(refiner) = refiner else {
                        return (matte.clone(), matte, Vec::new(), picture);
                    };
                    let grown = |m: &[u8]| finish_matte(m, w, h, job.grow, 0.0, 0.0);
                    let before = grown(&matte);
                    let mut yuv = Vec::new();
                    yuv_from_bgra(&picture, &mut yuv);
                    let after = match own.filter(|_| refiner.has_plate()) {
                        Some(own) => {
                            let mut own = grown(&own);
                            refiner.key(&yuv, &mut own, Some(&before));
                            own
                        }
                        None => {
                            let mut own = before.clone();
                            refiner.key(&yuv, &mut own, None);
                            own
                        }
                    };
                    (before, after, yuv, picture)
                })
                .collect();
            let plate = self.refiners.first().filter(|r| r.has_plate());
            let mut ready = Vec::new();
            for (before, after, yuv, picture) in keyed {
                let keyed = Keyed {
                    before,
                    after,
                    plate: plate.map(|refiner| (refiner, &yuv[..])),
                };
                ready.extend(self.mender.push(keyed, picture));
            }
            self.emit(ready)?;
        }
    }

    /// The finished frames go to the file (a background's wait until their shot is over: any of
    /// them may show what another hides).
    fn emit(&mut self, ready: Vec<Frame>) -> Result<(), String> {
        let (job, shows) = (self.job, self.shows);
        let mut ready = ready.into_iter();
        loop {
            let some: Vec<_> = ready.by_ref().take(SIDE_BY_SIDE).collect();
            if some.is_empty() {
                return Ok(());
            }
            let from = self.emitted;
            let drawn: Vec<_> = (some.into_par_iter())
                .zip(Self::hands(&mut self.refiners))
                .enumerate()
                .map(|(k, ((matte, picture), refiner))| {
                    // The box and shape of the frames the file shows (a held frame has its
                    // neighbor's).
                    let found = (from + k)
                        .is_multiple_of(BOX_STEP)
                        .then(|| box_and_shape(&matte, job.size.0, job.size.1));
                    let blank = is_empty(&matte);
                    (blank, found, finished(job, refiner, matte, picture, shows))
                })
                .collect();
            for (blank, found, bytes) in drawn {
                self.made.blank += usize::from(blank);
                if let Some((found, shape)) = found {
                    self.made
                        .boxes
                        .push((self.first + self.emitted, found, shape));
                }
                self.emitted += 1;
                let Some(to) = self.to_encoder.as_mut() else {
                    continue;
                };
                match self.backdrop.as_mut() {
                    Some(backdrop) if shows => backdrop.push(&bytes, to)?,
                    Some(backdrop) => backdrop.skip(to)?,
                    None => to
                        .write_all(&bytes)
                        .map_err(|e| format!("FFmpeg stopped taking frames: {e}"))?,
                }
            }
        }
    }
}

/// A file's frames hold the last good shape where Vision lost the subject (an outline holds and
/// fades on its own).
fn new_holder(job: &Job) -> Holder<Vec<u8>> {
    match job.output {
        Output::Outline => Holder::new(0, 0),
        _ => Holder::new(job.size.0, job.size.1),
    }
}

/// One frame as the file holds it, from its mended matte.
fn finished(
    job: &Job,
    refiner: Option<&mut EdgeRefiner>,
    mut matte: Vec<u8>,
    mut picture: Vec<u8>,
    shows: bool,
) -> Vec<u8> {
    let (w, h) = job.size;
    let finished = match refiner {
        // A subject clip (writeSubjectVideo): grown and keyed before (`mend`), its edge pixels
        // recolored, smoothed against the picture when there is a plate, then made crisp,
        // feathered and its open edges finished.
        Some(refiner) => {
            refiner.color(&mut picture, &matte);
            if job.refine > 0.0 && refiner.has_plate() {
                let luma = luma_from_bgra(&picture);
                matte = refine_edges(&matte, &luma, w, h, job.refine);
                // The smoothing closes the way into a notch of the key: what stays is a slip.
                if job.holes > 0.0 {
                    matte = fill_holes(&matte, w, h, SLIP);
                }
            }
            if job.crisp {
                crispen(&mut matte);
            }
            finish_subject(&matte, w, h, job.grow, job.feather, job.open_edges)
        }
        None => {
            if job.crisp {
                crispen(&mut matte);
            }
            finish_matte(&matte, w, h, job.grow, job.feather, job.open_edges)
        }
    };
    let mut out = Vec::with_capacity(w * h * 4);
    match job.output {
        Output::Matte => out.extend(
            finished
                .iter()
                .map(|v| if job.invert { 255 - v } else { *v }),
        ),
        Output::Subject => {
            for (p, m) in picture.as_chunks::<4>().0.iter().zip(&finished) {
                let alpha = (u32::from(p[3]) * u32::from(*m) + 127) / 255;
                out.extend([p[2], p[1], p[0], alpha as u8]);
            }
        }
        Output::Silhouette => {
            for m in &finished {
                out.extend([job.color[0], job.color[1], job.color[2], *m]);
            }
        }
        Output::Background if shows => out = clean_background::holed(&picture, &finished, w, h),
        Output::Background | Output::Outline => {}
    }
    out
}

fn run_cutout(job: &Job, picked: Option<&Picked>) -> Result<Made, String> {
    let (w, h) = job.size;
    let mut shots = shots(job, picked)?;
    let mut decode = decoder(job)?;
    let decode_err = drain(&mut decode);
    // A pick's second pass reads its kept mattes instead of asking Vision again.
    let mut helper = match picked {
        Some(_) => None,
        None => Some(vision(job, false)?),
    };
    let helper_err = helper.as_mut().map(drain);
    // An outline makes no file: its shapes are traced here.
    let mut encode = match job.output {
        Output::Outline => None,
        _ => Some(encoder(job)?),
    };
    let encode_err = encode.as_mut().map(drain);

    // The decoded pictures go to the helper and, through a queue, to the steadier here. The
    // helper holds up to 1 MB of mattes before it writes them (18 at 320x180), so a short queue
    // would wait on it forever; the queue stays small anyway, as the helper stops reading once its
    // own output is full. The mattes are read on a thread too, so Vision goes on while the frames
    // before are worked on. A pick's second pass reads the pictures here, one at a time.
    let (send, pictures) = channel::<Vec<u8>>();
    let (found, frames) = sync_channel::<Result<Frame, String>>(SIDE_BY_SIDE);
    let mut decoded = decode.stdout.take().ok_or("FFmpeg gave no output.")?;
    let mut writer = None;
    let mut reader = None;
    let mut decoded_here = None;
    let first = job.range.map_or(0, |(first, _)| first);
    if let Some(helper) = helper.as_mut() {
        let mut to_helper = helper
            .stdin
            .take()
            .ok_or("The kino-cutout helper took no input.")?;
        writer = Some(std::thread::spawn(move || {
            let mut buf = vec![0u8; w * h * 4];
            while let Ok(true) = read_frame(&mut decoded, &mut buf) {
                if send.send(buf.clone()).is_err() || to_helper.write_all(&buf).is_err() {
                    break;
                }
            }
        }));
        let mut from_helper = helper
            .stdout
            .take()
            .ok_or("The kino-cutout helper gave no output.")?;
        reader = Some(std::thread::spawn(move || {
            loop {
                let mut matte = vec![0u8; w * h];
                let frame = match read_frame(&mut from_helper, &mut matte) {
                    Ok(true) => match pictures.recv() {
                        Ok(picture) => Ok((matte, picture)),
                        Err(_) => Err("kino-cutout gave more mattes than frames.".into()),
                    },
                    Ok(false) => break,
                    Err(e) => Err(format!("kino-cutout: {e}")),
                };
                let over = frame.is_err();
                if found.send(frame).is_err() || over {
                    break;
                }
            }
        }));
    } else {
        decoded_here = Some(decoded);
    }
    let to_encoder = match encode.as_mut() {
        Some(child) => Some(child.stdin.take().ok_or("FFmpeg took no input.")?),
        None => None,
    };
    let backdrop = (job.output == Output::Background).then(|| {
        let painter = clean_background::painter(job.painter.clone());
        Backdrop::new(w, h, job.target.with_extension("frames"), painter)
    });
    let marks = job.marks.iter().map(|mark| Mark {
        frames: (
            mark.frames.0.saturating_sub(first),
            mark.frames.1.saturating_sub(first),
        ),
        ..mark.clone()
    });
    let made = Made {
        frames: 0,
        empty: 0,
        held: 0,
        blank: 0,
        left: Vec::new(),
        picked: None,
        repairs: Value::Null,
        filled: Value::Null,
        soft: 0.0,
        boxes: Vec::new(),
        outline: Vec::new(),
        outline_size: crate::cutout_outline::outline_size(w, h),
    };
    let mut line = Line {
        job,
        first,
        shows: true,
        refiners: Vec::new(),
        steadier: Steadier::new(w, h),
        holder: new_holder(job),
        mender: Mender::new(w, h, job.fps, job.holes > 0.0, marks.collect()),
        backdrop,
        to_encoder,
        made,
        seen: 0,
        soft: 0,
        emitted: 0,
    };
    line.start(&mut shots[0]);
    let mut failure: Option<String> = None;
    let mut unpacked = Vec::with_capacity(w * h * 2);
    let mut index = 0;
    // What Vision found is kept for the next cut-out of this part (`KeptMattes`).
    let keep_mattes = job
        .kept_mattes
        .as_ref()
        .filter(|_| job.video && picked.is_none_or(|p| p.report.is_none()));
    let (mut raw, mut raw_bytes) = (Vec::new(), 0u64);
    // Taking the figure out leaves the others whole: each picture's alpha says where they are.
    let alone = job.output == Output::Background;
    let mut others: Option<Vec<u8>> = None;
    // The next frame; when it need not wait, only one that is there already.
    let mut next = |wait: bool| -> Option<Result<Frame, String>> {
        let (Some(picked), Some(decoded)) = (picked, decoded_here.as_mut()) else {
            let mut frame = if wait {
                frames.recv().ok()
            } else {
                frames.try_recv().ok()
            };
            if let (true, Some(Ok((_, picture)))) = (alone, frame.as_mut()) {
                clean_background::mark_others(picture, None);
            }
            return frame;
        };
        // The kept objects of this frame's matte, and its picture decoded again.
        let matte = picked.matte(index, w * h, &mut unpacked)?;
        // Where Vision lost everyone, the others are where they were.
        others = picked.others(index, w * h, &unpacked).or(others.take());
        index += 1;
        let mut picture = vec![0u8; w * h * 4];
        Some(match read_frame(decoded, &mut picture) {
            Ok(true) => {
                if alone {
                    clean_background::mark_others(&mut picture, others.as_deref());
                }
                Ok((matte, picture))
            }
            Ok(false) => Err("FFmpeg gave fewer frames the second time.".into()),
            Err(e) => Err(format!("FFmpeg: {e}")),
        })
    };
    let (mut shot, mut taken, mut left) = (0, 0, 0);
    while failure.is_none()
        && let Some(frame) = next(true)
    {
        let mut some = match frame {
            Ok(frame) => vec![frame],
            Err(e) => {
                failure = Some(e);
                break;
            }
        };
        if taken == shots[shot].end {
            if let Err(e) = line.end() {
                failure = Some(e);
                break;
            }
            shot += 1;
            line.start(&mut shots[shot]);
        }
        while some.len() < SIDE_BY_SIDE && taken + some.len() < shots[shot].end {
            match next(false) {
                Some(Ok(frame)) => some.push(frame),
                Some(Err(e)) => {
                    failure = Some(e);
                    break;
                }
                None => break,
            }
        }
        taken += some.len();
        if !shots[shot].shows {
            left += some.len();
        }
        if keep_mattes.is_some() && raw_bytes <= MAX_KEPT_MATTES / 2 {
            let from = taken - some.len();
            let packed: Vec<_> = (some.par_iter().enumerate())
                .map(|(k, (matte, _))| match picked {
                    Some(picked) => picked.packed(from + k, w * h),
                    None => crate::cutout_pick::pack(matte),
                })
                .collect();
            raw_bytes += packed.iter().map(|p| p.len() as u64).sum::<u64>();
            raw.extend(packed);
        }
        if let Err(e) = line.take(some) {
            failure.get_or_insert(e);
        }
    }
    if failure.is_none() {
        failure = line.end().err();
    }
    let Line {
        mut mender,
        backdrop,
        to_encoder,
        mut made,
        seen,
        soft,
        ..
    } = line;
    if let Some(backdrop) = backdrop {
        made.filled = clean_background::facts(&backdrop.filled, first, job.fps);
    }
    // The shots without the figure are said as such, not as frames it was lost in.
    made.empty = made.empty.saturating_sub(left);
    made.blank = made.blank.saturating_sub(left);
    made.left = (shots.iter())
        .filter(|shot| !shot.shows)
        .map(|shot| [first + shot.from, first + shot.end.min(taken)])
        .collect();
    made.repairs = repairs_facts(&mut mender, first, job.fps);
    drop(to_encoder);
    drop(frames);
    drop(decoded_here);
    if failure.is_some() {
        // Nothing reads the helper any more: stop it and the reader so neither waits forever.
        if let Some(helper) = helper.as_mut() {
            let _ = helper.kill();
        }
        let _ = decode.kill();
    }
    for thread in [writer, reader].into_iter().flatten() {
        let _ = thread.join();
    }
    let helper_status = match helper.as_mut() {
        Some(helper) => Some(helper.wait().map_err(|e| e.to_string())?),
        None => None,
    };
    let decode_status = decode.wait().map_err(|e| e.to_string())?;
    let encode_status = match encode.as_mut() {
        Some(child) => Some(child.wait().map_err(|e| e.to_string())?),
        None => None,
    };
    let (helper_text, decode_text, encode_text) = (
        helper_err
            .map(|e| e.join().unwrap_or_default())
            .unwrap_or_default(),
        decode_err.join().unwrap_or_default(),
        encode_err
            .map(|e| e.join().unwrap_or_default())
            .unwrap_or_default(),
    );
    if let Some(e) = failure {
        let said = tail(&format!("{helper_text} {decode_text} {encode_text}"));
        return Err(if said.is_empty() {
            e
        } else {
            format!("{e} ({said})")
        });
    }
    if let Some(helper_status) = helper_status.filter(|s| !s.success()) {
        if helper_status.code() == Some(3) {
            return Err(format!(
                "The {} engine needs a newer macOS than this one: {}",
                job.engine,
                tail(&helper_text)
            ));
        }
        return Err(format!("kino-cutout failed: {}", tail(&helper_text)));
    }
    if !decode_status.success() {
        return Err(format!(
            "FFmpeg could not read the file: {}",
            tail(&decode_text)
        ));
    }
    if encode_status.is_some_and(|s| !s.success()) {
        return Err(format!(
            "FFmpeg could not write the cut-out: {}",
            tail(&encode_text)
        ));
    }
    if let Some(kept) = keep_mattes.filter(|_| raw.len() == made.frames) {
        let report = picked.map_or(Value::Null, |p| p.report(job.fps));
        kept.write(&raw, &report);
    }
    made.soft = if seen > 0 {
        (1000.0 * soft as f64 / seen as f64).round() / 1000.0
    } else {
        0.0
    };
    Ok(made)
}

/// The most dropped, kept and open places the facts list each.
const MAX_REPAIRS: usize = 40;
const MAX_REPAIRS_SAID: usize = 4;

/// What was mended, for the receipt (`repairs_note`): [from, to] in file seconds and [x, y] in %
/// of the clip for each piece, and the marks that did nothing.
fn repairs_facts(mender: &mut Mender, first: usize, fps: f64) -> Value {
    let repairs = mender.report();
    let list = |seen: &[Seen]| {
        let rows: Vec<Value> = seen
            .iter()
            .take(MAX_REPAIRS)
            .map(|s| {
                let second = |frame: usize| round((first + frame) as f64 / fps, 3);
                json!([second(s.first), second(s.last), s.at.map(f64::round)])
            })
            .collect();
        json!([seen.len(), rows])
    };
    let unused: Vec<Value> = mender
        .marks
        .iter()
        .filter(|m| !m.used)
        .map(|m| {
            let place = match m.area {
                Area::Point(p) => json!(p),
                Area::Box(b) => json!(b),
            };
            json!([m.keep, place])
        })
        .collect();
    json!({
        "filled": repairs.filled, "filledFrames": repairs.filled_frames,
        "dropped": list(&repairs.dropped), "kept": list(&repairs.kept), "open": list(&repairs.open),
        "unused": unused,
    })
}

/// The receipt's words for what was mended and what may still look wrong, at the scene seconds
/// the copy shows them.
fn repairs_note(repairs: &Value, copy: Option<&Layer>) -> String {
    let places = |key: &str| -> Option<(u64, String)> {
        let count = repairs[key][0].as_u64().filter(|n| *n > 0)?;
        let scene = |second: f64| match copy.filter(|l| l.layer_type.as_str() == "video") {
            Some(l) => kino_anim::playback::media_scene_time(l, second).map(|t| round(t, 2)),
            None => Some(0.0),
        };
        // (from, to, how large: 0 is the largest, where), only what the copy shows.
        let rows = repairs[key][1].as_array()?;
        let mut shown: Vec<(f64, f64, usize, &Value)> = rows
            .iter()
            .enumerate()
            .filter_map(|(k, row)| {
                let (from, to) = (scene(row[0].as_f64()?)?, scene(row[1].as_f64()?)?);
                Some((from.min(to), from.max(to), k, &row[2]))
            })
            .collect();
        let n = shown.len() as u64 + count.saturating_sub(rows.len() as u64);
        shown.sort_by(|a, b| a.0.total_cmp(&b.0));
        // What is there at the same time is said once, at the largest one's place.
        let mut groups: Vec<(f64, f64, usize, &Value, usize)> = Vec::new();
        for (from, to, k, at) in shown {
            match groups.last_mut().filter(|g| from <= g.1 + 0.1) {
                Some(g) => {
                    g.1 = g.1.max(to);
                    g.4 += 1;
                    if k < g.2 {
                        (g.2, g.3) = (k, at);
                    }
                }
                None => groups.push((from, to, k, at, 1)),
            }
        }
        groups.sort_by_key(|g| g.2);
        groups.truncate(MAX_REPAIRS_SAID);
        groups.sort_by(|a, b| a.0.total_cmp(&b.0));
        let said: Vec<String> = groups
            .iter()
            .map(|(from, to, _, at, _)| {
                let place = |k: usize| at[k].as_f64().unwrap_or(0.0);
                let time = if from == to {
                    format!("{from} s")
                } else {
                    format!("{from}-{to} s")
                };
                format!("at {time} near [{:.0}, {:.0}]", place(0), place(1))
            })
            .collect();
        if said.is_empty() {
            return None;
        }
        let rest = n.saturating_sub(groups.iter().map(|g| g.4 as u64).sum());
        let more = if rest > 0 {
            format!(", and {rest} more")
        } else {
            String::new()
        };
        Some((n, format!("{}{more}", said.join(", "))))
    };
    let some = |n: u64, what: &str| format!("{n} {what}{}", if n == 1 { "" } else { "s" });
    let mut done = Vec::new();
    if let Some(frames) = repairs["filledFrames"].as_u64().filter(|n| *n > 0) {
        done.push(format!(
            "holes in the subject filled in {}",
            some(frames, "frame")
        ));
    }
    if let Some((n, at)) = places("dropped") {
        done.push(format!("{} dropped {at}", some(n, "loose piece")));
    }
    let mut doubt = Vec::new();
    if let Some((n, at)) = places("kept") {
        doubt.push(format!("{} kept {at}", some(n, "loose piece")));
    }
    if let Some((n, at)) = places("open") {
        doubt.push(format!("{} left open {at}", some(n, "hole")));
    }
    let mut note = String::new();
    if !done.is_empty() {
        note.push_str(&format!("; mended: {}", done.join(", ")));
    }
    if !doubt.is_empty() {
        note.push_str(&format!(
            "; may look wrong: {} (% of the clip). Look there; cut_out again with keep or drop [{{point:[x, y], from, to}}] mends it in place",
            doubt.join(", ")
        ));
    }
    for mark in repairs["unused"].as_array().into_iter().flatten() {
        let place: Vec<String> = mark[1]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|v| Some(v.as_f64()?.to_string()))
            .collect();
        let place = place.join(", ");
        note.push_str(&if mark[0] == true {
            format!("; keep [{place}] found nothing more to keep")
        } else {
            format!("; drop [{place}] found no loose piece or hole there (a part of the subject itself needs a box)")
        });
    }
    note
}

/// The filter that puts a part's frames at their own times in a file as long as the clip, how many
/// pictures that file holds, and the picture that is empty again after the part. One empty picture
/// at the start, one after the part and one at the clip's end stand for all the empty frames, so
/// the file costs only the part and frame n of it is still frame n of the clip.
fn placed_part(job: &Job, (first, end): (usize, usize)) -> (String, usize, usize) {
    let (format, empty) = match job.output {
        Output::Matte => ("gray", "black"),
        _ => ("yuva420p", "black@0"),
    };
    let lead = usize::from(first > 0);
    let after = lead + (end - first);
    let frames = job.clip_frames.max(end);
    let (last, closing) = (frames - 1, (frames - end).min(2));
    let place = format!(
        "if(lt(N\\,{lead})\\,0\\,if(lt(N\\,{after})\\,N+{}\\,if(eq(N\\,{after})\\,{end}\\,{last})))",
        first - lead
    );
    (
        format!("format={format},tpad=start={lead}:stop=-1:color={empty},setpts={place}"),
        after + closing,
        after,
    )
}

/// The FFmpeg that encodes the finished frames into the cut-out file.
fn encoder(job: &Job) -> Result<Child, String> {
    let (w, h) = job.size;
    let (pix_in, pix_out) = match job.output {
        Output::Matte => ("gray", "gray"),
        _ => ("rgba", "rgba"),
    };
    let mut encode_cmd = ffmpeg();
    encode_cmd
        .args(["-y", "-f", "rawvideo", "-pix_fmt", pix_in, "-s"])
        .arg(format!("{w}x{h}"));
    if job.video {
        encode_cmd.arg("-r").arg(format!("{}", job.fps));
    }
    encode_cmd.args(["-i", "pipe:0", "-an", "-sn"]);
    if let Some(range) = job.range {
        let (filter, pictures, after) = placed_part(job, range);
        encode_cmd
            .arg("-vf")
            .arg(filter)
            .args(["-frames:v", &pictures.to_string()])
            .args(["-fps_mode", "passthrough", "-force_key_frames"])
            .arg(format!("expr:eq(n,1)+eq(n,{after})"));
        if job.output == Output::Matte {
            // An MP4 says only its average rate, which the empty stretches pull down.
            encode_cmd
                .args(["-bf", "0", "-metadata"])
                .arg(format!("comment={FRAME_RATE_TAG}{}", job.fps));
        }
    }
    let keys = (job.fps.round().max(1.0) as u32).to_string();
    if !job.video {
        encode_cmd.args([
            "-frames:v",
            "1",
            "-c:v",
            "png",
            "-pix_fmt",
            pix_out,
            "-f",
            "image2",
        ]);
    } else if job.output == Output::Matte {
        encode_cmd.args([
            "-c:v", "libx264", "-preset", "veryfast", "-crf", "14", "-g", &keys,
        ]);
        encode_cmd.args([
            "-keyint_min",
            &keys,
            "-pix_fmt",
            "yuv420p",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ]);
    } else {
        encode_cmd.args([
            "-c:v",
            "libvpx-vp9",
            "-pix_fmt",
            "yuva420p",
            "-crf",
            "18",
            "-b:v",
            "0",
        ]);
        encode_cmd.args([
            "-deadline",
            "realtime",
            "-cpu-used",
            "8",
            "-row-mt",
            "1",
            "-auto-alt-ref",
            "0",
        ]);
        encode_cmd.args(["-g", &keys, "-keyint_min", &keys, "-f", "webm"]);
    }
    encode_cmd
        .arg(&job.target)
        .stdin(Stdio::piped())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("FFmpeg did not start: {e}"))
}

pub(crate) fn uploaded(record: &kino_store::MediaRecord) -> Option<UploadedMediaRecord> {
    serde_json::to_value(record)
        .ok()
        .and_then(|v| serde_json::from_value(v).ok())
}

/// The engine to run and the helper, or the plain reason none can run here.
fn choose_engine(
    svc: &AgentService,
    asked: &str,
) -> Result<
    (
        PathBuf,
        kino_platform::helpers::CutoutEnginesInfo,
        &'static str,
    ),
    String,
> {
    let what = "cut_out";
    match asked {
        "person" => cutout_helper(svc, what, "person").map(|(p, i)| (p, i, "person")),
        "subject" => cutout_helper(svc, what, "subject").map(|(p, i)| (p, i, "subject")),
        _ => match cutout_helper(svc, what, "subject") {
            Ok((p, i)) => Ok((p, i, "subject")),
            Err(first) => cutout_helper(svc, what, "person")
                .map(|(p, i)| (p, i, "person"))
                .map_err(|_| first),
        },
    }
}

/// Below this share of samples with a person or face, the people scan calls the clip drawn.
const PEOPLE_SHARE: f64 = 0.5;

/// One engine's pass of a behind cut-out: its time and what it found, for the note.
struct Pass {
    engine: &'static str,
    seconds: f64,
    found: u64,
    frames: u64,
    none: bool,
}

/// The cut-out a pass made and kept (the fuller one when a pass is mostly empty).
struct Kept {
    facts: Value,
    settings: Value,
    record: Option<kino_store::MediaRecord>,
    cached: bool,
    engine: &'static str,
    empty: u64,
}

/// The samples of the people scan kept beside the file (`.people-v1`), or none.
fn people_samples(file: &Path) -> Vec<Value> {
    let mut path = file.as_os_str().to_owned();
    path.push(".people-v1");
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .and_then(|saved| saved.get("samples").and_then(Value::as_array).cloned())
        .unwrap_or_default()
}

/// `behindEngines`: the engines behind tries, in order, each with why. A clip the people scan
/// finds mostly without people (a drawn or partial figure) goes straight to the subject engine;
/// otherwise the person engine first, then the subject engine when it finds no one. An engine
/// this computer lacks is left out.
fn behind_engines(samples: &[Value], person: bool, subject: bool) -> Vec<(String, String)> {
    let has = |sample: &Value, key: &str| {
        sample
            .get(key)
            .and_then(Value::as_array)
            .is_some_and(|items| !items.is_empty())
    };
    let with_people = samples
        .iter()
        .filter(|sample| has(sample, "people") || has(sample, "faces"))
        .count();
    let scanned = format!(
        "the people scan found a person or face in {with_people} of {} samples of the clip",
        samples.len()
    );
    let drawn = !samples.is_empty() && (with_people as f64 / samples.len() as f64) < PEOPLE_SHARE;
    let order: Vec<(String, String)> = if drawn {
        vec![("subject".into(), scanned)]
    } else {
        let why = if samples.is_empty() {
            "the clip has no people scan yet (a full check makes one)".to_string()
        } else {
            scanned
        };
        vec![
            ("person".into(), why),
            ("subject".into(), "the person engine found no one".into()),
        ]
    };
    let usable: Vec<(String, String)> = order
        .iter()
        .filter(|(engine, _)| if engine == "person" { person } else { subject })
        .cloned()
        .collect();
    // The person engine is missing here: only the subject engine is left, and the note says why.
    if usable.len() == 1 && usable[0].0 == "subject" && order.len() > 1 {
        return vec![(
            "subject".into(),
            "the person engine is not available on this computer".into(),
        )];
    }
    if usable.is_empty() { order } else { usable }
}

/// Which engine behind used and why; with two passes, what the other one found and the time
/// each took (the pass not kept is the time the second engine cost).
fn behind_note(
    tried: &[Pass],
    passes: &[(String, String)],
    engine: &str,
    facts: &Value,
    name: &str,
) -> String {
    let timed = |pass: &Pass| format!("{} s", round(pass.seconds, 1));
    let empty = facts["empty"].as_u64().unwrap_or(0);
    if tried.len() <= 1 {
        let other = if engine == "person" && empty > 0 {
            " (engine:\"subject\" finds any subject)"
        } else {
            ""
        };
        let why = passes.first().map_or("", |(_, why)| why.as_str());
        let why = match why.strip_suffix(" of the clip") {
            Some(start) => format!("{start} of \"{name}\""),
            None => why.to_string(),
        };
        return format!("behind used the {engine} engine{other}: {why}");
    }
    let (Some(other), Some(kept)) = (
        tried.iter().find(|pass| pass.engine != engine),
        tried.iter().find(|pass| pass.engine == engine),
    ) else {
        return String::new();
    };
    let found = if other.none {
        format!("found no one in \"{name}\"")
    } else {
        format!(
            "found {} in only {} of {} frames of \"{name}\"",
            if other.engine == "person" {
                "a person"
            } else {
                "a subject"
            },
            other.found,
            other.frames
        )
    };
    format!(
        "the {} engine {found} ({}); behind kept the {engine} engine's cut-out ({})",
        other.engine,
        timed(other),
        timed(kept)
    )
}

/// `cut_out` (`cutOut`): makes or reuses the cut-out file, then adds the copy layer.
/// The top one of a clip's copies without its subject.
fn background_of<'a>(scene: &'a kino_schema::Scene, clip: &str) -> Option<&'a str> {
    let of = |l: &&Layer| l.extra.get(BACKGROUND_OF).and_then(Value::as_str) == Some(clip);
    scene.layers.iter().rfind(of).map(|l| l.id.as_str())
}

pub async fn apply(svc: &AgentService, doc: &Document, op: &Value) -> Result<Reached, String> {
    if op.get("engine").and_then(Value::as_str) == Some("color") {
        return crate::cutout_clear::apply(svc, doc, op).await;
    }
    let scene_id = op.get("sceneId").and_then(Value::as_str).unwrap_or("");
    let layer_id = op
        .get("layerId")
        .and_then(Value::as_str)
        .ok_or("cut_out needs layer: the video or image layer whose subject to cut out.")?;
    let scene = doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| format!("No scene \"{scene_id}\"."))?;
    let layer = scene
        .layers
        .iter()
        .find(|l| l.id == layer_id)
        .ok_or_else(|| format!("No layer \"{layer_id}\" in this scene."))?;
    let name = label(layer).to_string();
    let kind = layer.layer_type.as_str();
    if kind != "video" && kind != "image" {
        return Err(format!(
            "cut_out finds the subject of a video or image layer, and \"{name}\" is a {kind} layer."
        ));
    }
    let (media_id, file) = match library_file(svc, layer) {
        Ok(found) => found,
        Err(e) => return fall_back(doc, op, &name, e),
    };
    let record = svc.media().read_record(&media_id).ok().flatten();
    let mime = record
        .as_ref()
        .and_then(|r| r.mime.clone())
        .unwrap_or_default();
    if mime == "image/svg+xml" {
        return Err(format!(
            "\"{name}\" is an SVG drawing: its shapes already have their own transparency, so there is no photo to cut out."
        ));
    }
    let frame_count = record
        .as_ref()
        .and_then(|r| r.extra.get("frameCount"))
        .and_then(Value::as_f64)
        .unwrap_or(1.0);
    let animated = record
        .as_ref()
        .and_then(|r| r.extra.get("animated"))
        .and_then(Value::as_bool)
        == Some(true);
    if mime == "image/gif" && (animated || frame_count > 1.0) {
        return Err(format!(
            "\"{name}\" is an animated GIF; cut_out works on videos and still images. Import the clip as MP4 or WebM."
        ));
    }
    let video = kind == "video";
    let output = Output::named(op.get("output").and_then(Value::as_str));
    if (op.get("keep").is_some() || op.get("drop").is_some())
        && let Some(clip) = layer.extra.get("cutoutOf").and_then(Value::as_str)
        && let Some(clip) = scene.layers.iter().find(|l| l.id == clip)
    {
        return Err(format!(
            "\"{name}\" is the cut-out: send keep and drop on its clip, layer:\"{}\". The cut-out is then mended in place.",
            label(clip)
        ));
    }
    // engine given and an older cut-out of this layer made with the other engine: this one takes
    // its place, ID and (unless name is given) name, so every layer that points at it keeps working.
    let replaced = replaced_cut_out(op, scene, layer, output);
    let cutout_id = replaced
        .as_ref()
        .map(|old| old.id.clone())
        .or_else(|| {
            op.get("cutoutId")
                .and_then(Value::as_str)
                .map(str::to_string)
        })
        .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
    let cutout_name = op
        .get("cutoutName")
        .and_then(Value::as_str)
        .filter(|_| replaced.is_none() || op.get("cutoutNamed") == Some(&json!(true)))
        .map(str::to_string)
        .or_else(|| {
            replaced
                .as_ref()
                .map(|old| old.name.chars().take(200).collect())
        })
        .unwrap_or_else(|| format!("{}-{}", strip_extension(&name), output.name()));
    let reference = op.get("referenceId").and_then(Value::as_str);
    let behind = op.get("behindText") == Some(&json!(true));
    if let Some(reference) = reference
        && !scene.layers.iter().any(|l| l.id == reference)
    {
        return Err(format!("No layer \"{reference}\" in this scene."));
    }
    // Refused before any picture is decoded when it is empty.
    let span = requested_span(doc, op, layer, scene.duration)?;

    let probe_file = file.clone();
    let (file_w, file_h, fps) = tokio::task::spawn_blocking(move || probe_video(&probe_file))
        .await
        .map_err(|e| e.to_string())??;
    if video && crate::footage_measure::over_1080p(file_w.into(), file_h.into()) {
        return Err(format!(
            "The clip is {file_w}x{file_h}; cut_out reads videos up to 1080p (no 4K decoding). Import a 1080p copy and cut that out."
        ));
    }
    let asked = op
        .get("engine")
        .and_then(Value::as_str)
        .unwrap_or("auto")
        .to_string();
    // points pick among the subject engine's objects (`matteSlot`); time is file seconds of a clip.
    let pick = match op.get("points") {
        Some(points) => Some(Pick {
            points: check_points("points", points)?,
            exclude: match op.get("exclude") {
                Some(exclude) => check_points("exclude", exclude)?,
                None => Vec::new(),
            },
            time: if video {
                op.get("time").and_then(Value::as_f64).unwrap_or(0.0)
            } else {
                0.0
            },
        }),
        None => None,
    };
    let asked = if pick.is_some() {
        "subject".to_string()
    } else {
        asked
    };
    // behind with no engine or points of the agent's own: the clip's people scan (one small file,
    // nothing decoded) and the engines on this computer order the engines to try.
    let behind_auto = behind && op.get("engine").is_none() && pick.is_none();
    let passes: Vec<(String, String)> = if behind_auto {
        let svc_for_helper = svc.clone();
        let (person, subject) = tokio::task::spawn_blocking(move || {
            let here = |engine| cutout_helper(&svc_for_helper, "cut_out", engine).is_ok();
            (here("person"), here("subject"))
        })
        .await
        .map_err(|e| e.to_string())?;
        behind_engines(&people_samples(&file), person, subject)
    } else {
        vec![(asked, String::new())]
    };

    // grow, feather and a numeric openEdges are in the layer's own pixels; Vision's matte is at
    // the analysis size.
    let size = analysis_size(file_w, file_h);
    let per_layer = ((f64::from(file_w) / layer.width.max(1.0))
        * (f64::from(file_h) / layer.height.max(1.0)))
    .sqrt()
        * (size.0 as f64 / f64::from(file_w));
    let px = |key: &str| {
        round(
            op.get(key).and_then(Value::as_f64).unwrap_or(0.0) * per_layer,
            2,
        )
    };
    let open_default = (DEFAULT_OPEN_EDGES * size.0.min(size.1) as f64).round();
    let open_edges = match op.get("openEdges") {
        Some(Value::Number(_)) => px("openEdges"),
        Some(Value::String(s)) if s == "keep" => 0.0,
        Some(Value::String(s)) if s == "fade" => open_default,
        Some(Value::String(s)) if s == "extend" => -open_default,
        _ if output == Output::Subject => -open_default,
        // The subject is taken out up to the picture's edge.
        _ if output == Output::Background => 0.0,
        _ => open_default,
    };
    let refine = match op.get("refine") {
        Some(Value::Bool(false)) => 0.0,
        Some(Value::Number(_)) => px("refine"),
        _ => REFINE_RADIUS,
    };
    let holes = if op.get("fillHoles") == Some(&json!(false)) {
        0.0
    } else {
        HOLE_SHARE
    };
    // edge "auto" (the subject's default): crisp on drawn footage, measured only when made.
    let edge = op
        .get("edge")
        .and_then(Value::as_str)
        .unwrap_or(if output == Output::Subject {
            "auto"
        } else {
            "soft"
        })
        .to_string();
    let color = op
        .get("color")
        .and_then(Value::as_str)
        .unwrap_or("#ffffff")
        .to_string();
    let invert = op.get("invert") == Some(&json!(true));
    let file_name = record
        .as_ref()
        .and_then(|r| r.name.clone())
        .unwrap_or_else(|| name.clone());
    let extension = match (video, output) {
        (false, _) => "png",
        (true, Output::Matte) => "mp4",
        (true, _) => "webm",
    };
    let made_name = format!("{} ({}).{extension}", base_name(&file_name), output.name());
    let step = op
        .get("step")
        .and_then(Value::as_u64)
        .map_or(OUTLINE_STEP, |s| s as usize);
    let points = op
        .get("detail")
        .and_then(Value::as_u64)
        .map_or(OUTLINE_POINTS, |p| p as usize);

    let job_fps = if fps > 0.0 { fps.min(MAX_FPS) } else { 30.0 };
    let clip_seconds = record
        .as_ref()
        .and_then(|r| r.extra.get("duration"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let clip_frames = if video {
        ((clip_seconds * job_fps).round() as usize).max(1)
    } else {
        1
    };
    // Only what the copy plays is cut out: its own span, or when the layer shows (and when the
    // cut-out it replaces did). A picked object is followed from the moment it was pointed at.
    let plays = span.or_else(|| {
        let old = replaced
            .as_ref()
            .and_then(|old| scene.layers.iter().find(|l| l.id == old.id));
        std::iter::once(layer)
            .chain(old)
            .filter_map(|l| kino_anim::playback::shown_range(l, scene.duration))
            .map(|(from, to)| [from, to])
            .reduce(|a, b| [a[0].min(b[0]), a[1].max(b[1])])
    });
    let range = plays
        .filter(|_| video && clip_frames > 1)
        .and_then(|span| source_frames(layer, span, job_fps, clip_frames))
        .map(|(first, end)| match &pick {
            Some(pick) => {
                let at = ((pick.time * job_fps).round() as usize).min(clip_frames - 1);
                (first.min(at), end.max(at + 1))
            }
            None => (first, end),
        });
    // keep and drop, kept as [keep, place, the clip's frames [first, end) or null].
    let mut marks: Vec<Value> = Vec::new();
    for field in ["keep", "drop"] {
        let Some(value) = op.get(field) else {
            continue;
        };
        for (area, span) in read_marks(field, value)? {
            let place = match area {
                Area::Point(p) => json!(p),
                Area::Box(b) => json!(b),
            };
            let frames = span.filter(|_| video).map(|[from, to]| {
                let to = to.min(scene.duration).max(from);
                marked_frames(layer, [from, to], job_fps)
            });
            marks.push(json!([field == "keep", place, frames]));
        }
    }
    let source = Source {
        name: name.clone(),
        file: file.clone(),
        media_id: media_id.clone(),
        project: doc.id.clone(),
        video,
        size,
        fps: job_fps,
        frames: clip_frames,
    };

    // The shot the figure is in: the one pointed at, else the first one the copy plays (not the
    // last moment of one that is cut off there).
    let cuts = clip_cuts(svc, &source).await;
    let figure = (!cuts.is_empty()).then(|| {
        let (from, to) = match (&pick, plays) {
            (Some(pick), _) => ((pick.time * job_fps).round() as usize, 0),
            (None, Some(span)) => played_frames(layer, span, job_fps, clip_frames, 0.0),
            (None, None) => (0, clip_frames),
        };
        let start = |frame: usize| (cuts.iter().copied().rfind(|cut| *cut <= frame)).unwrap_or(0);
        let next = cuts.iter().copied().find(|cut| *cut > from);
        match next {
            Some(cut) if cut < to && ((cut - from) as f64) < SHORT_SHOT * job_fps => cut,
            _ => start(from),
        }
    });

    let (bytes, modified) = file_stamp(&file);
    // Each pass's engine, time and what it found (the behind note), and the cut-out kept.
    let mut tried: Vec<Pass> = Vec::new();
    let mut kept: Option<Kept> = None;
    for (index, (asked, _)) in passes.iter().enumerate() {
        let last = index + 1 == passes.len();
        let began = Instant::now();
        let svc_for_helper = svc.clone();
        let asked = asked.clone();
        let chosen = tokio::task::spawn_blocking(move || choose_engine(&svc_for_helper, &asked))
            .await
            .map_err(|e| e.to_string())?;
        let (helper_path, info, engine) = match chosen {
            Ok(chosen) => chosen,
            Err(e) if pick.is_some() => {
                return Err(format!(
                    "points pick objects found by the subject engine: {e}"
                ));
            }
            Err(e) => return fall_back(doc, op, &name, e),
        };
        if pick.is_some() && !info.pick {
            return Err(format!(
                "cut_out: this kino-cutout helper (version {}, macOS {}) cannot pick objects with points; a newer kino.app carries one that can.",
                info.version, info.mac_os
            ));
        }
        let mut settings = json!({
            "format": CUTOUT_FORMAT, "file": [media_id, bytes, modified.to_string()],
            "helper": info.version, "macOS": info.mac_os.split('.').next(), "engine": engine,
            "output": output.name(), "grow": px("grow"), "feather": px("feather"), "open": open_edges,
            "refine": refine, "holes": holes, "edge": edge, "color": color, "invert": invert,
            "name": made_name,
        });
        if output == Output::Outline {
            // The shapes, not the stroke, are kept: color and width only style the layer.
            settings["color"] = Value::Null;
            settings["outline"] = json!([step, points]);
        }
        if let Some(pick) = &pick {
            settings["pick"] = json!([pick.points, pick.exclude, pick.time]);
        }
        if !marks.is_empty() {
            settings["marks"] = json!(marks);
        }
        if let Some(figure) = figure.filter(|_| engine != "person") {
            settings["figure"] = json!(figure);
        }
        let (facts, copy_record, cached) =
            match cut(svc, &source, helper_path, &settings, range).await {
                Cut::Ready(facts, copy, cached) => (facts, copy.map(|r| *r), cached),
                Cut::Empty(frames) => {
                    // This engine found no one: the next one tries (behind only), else it is
                    // the answer below.
                    tried.push(Pass {
                        engine,
                        seconds: began.elapsed().as_secs_f64(),
                        found: 0,
                        frames: frames as u64,
                        none: true,
                    });
                    if !last {
                        continue;
                    }
                    if kept.is_some() {
                        break;
                    }
                    let looked: Vec<&str> = tried.iter().map(|p| p.engine).collect();
                    return no_subject(doc, op, scene, &name, &looked, frames, video)
                        .or_else(|e| fall_back(doc, op, &name, e));
                }
                Cut::Failed(e) => return Err(e),
            };
        let frames = facts["frames"].as_u64().unwrap_or(0);
        let empty = facts["empty"].as_u64().unwrap_or(0);
        tried.push(Pass {
            engine,
            seconds: began.elapsed().as_secs_f64(),
            found: frames.saturating_sub(empty),
            frames,
            none: false,
        });
        let this = Kept {
            facts,
            settings,
            record: copy_record,
            cached,
            engine,
            empty,
        };
        // Mostly empty (over half the frames): the next engine may do better; keep the fuller one.
        if !last && empty * 2 > frames {
            if kept.as_ref().is_none_or(|k| empty < k.empty) {
                kept = Some(this);
            }
            continue;
        }
        if kept.as_ref().is_some_and(|k| k.empty <= empty) {
            break;
        }
        kept = Some(this);
        break;
    }
    let Some(Kept {
        facts,
        settings,
        record: copy_record,
        cached,
        engine,
        ..
    }) = kept
    else {
        return Err(format!("\"{name}\" has no picture to cut out."));
    };
    // Which engine behind used and why, and with two passes what each found and the time each
    // took (the pass not kept is the time the second engine cost).
    let behind_note = behind_auto.then(|| behind_note(&tried, &passes, engine, &facts, &name));

    // An outline has no file: a path layer of its shapes takes the copy's place.
    let Some(copy_record) = copy_record else {
        return add_outline_layer(&OutlineLayer {
            doc,
            op,
            scene,
            layer,
            facts: &facts,
            cached,
            engine,
            id: &cutout_id,
            name: &cutout_name,
            span,
        });
    };
    let new_media =
        uploaded(&copy_record).ok_or("The cut-out's library record could not be read.")?;
    let mut media_by_id = HashMap::new();
    if let Some(prev) = record.as_ref().and_then(uploaded) {
        media_by_id.insert(prev.id.clone(), prev);
    }
    media_by_id.insert(new_media.id.clone(), new_media.clone());
    let ctx = OperationContext {
        media_by_id,
        ..Default::default()
    };

    // A copy of the layer right above it, then its new file, name and look.
    let first_id = if replaced.is_some() {
        uuid::Uuid::new_v4().to_string()
    } else {
        cutout_id.clone()
    };
    let chosen = HashMap::from([(layer_id.to_string(), first_id)]);
    let copied = duplicate_layers(doc, scene_id, &[layer_id.to_string()], Some(&chosen))
        .map_err(|e| e.to_string())?;
    let mut next = copied.document;
    let mut copy_id = copied
        .root_ids
        .first()
        .cloned()
        .ok_or("The layer could not be copied.")?;
    // A cut-out made with the other engine gives way to this one: the new copy takes its place in
    // the stack and its ID, so what points at it keeps working.
    let mended = replaced.as_ref().is_some_and(|old| old.mended);
    let mut kept_span = false;
    if let Some(old) = &replaced
        && let Some(kept) = take_place(
            &mut next,
            scene_id,
            &copy_id,
            &old.id,
            span.is_some(),
            old.mended,
        )
    {
        kept_span = kept;
        copy_id = old.id.clone();
    }
    let fps_used = facts["fps"].as_f64().unwrap_or(30.0);
    let (samples, subject) = subject_marks(layer, scene, &facts, output, video);
    let shapes = if subject.is_some() {
        shape_rows(&samples)
    } else {
        Vec::new()
    };
    let mut glow_kept = false;
    if let Some(s) = next.scenes.iter_mut().find(|s| s.id == scene_id)
        && let Some(copy) = s.layers.iter_mut().find(|l| l.id == copy_id)
    {
        let mut value = serde_json::to_value(&*copy).map_err(|e| e.to_string())?;
        let obj = value.as_object_mut().ok_or("The copy is not a layer.")?;
        obj.remove(BACKGROUND_OF);
        obj.insert(output.clip_field().into(), json!(layer_id));
        obj.insert("cutoutEngine".into(), json!(engine));
        obj.insert("cutoutOutput".into(), json!(output.name()));
        // A layer that was itself a copy brought its own; a whole clip never needs more.
        obj.remove(PART);
        if let Some(part) = part_made(&new_media.id, &facts, &settings, clip_frames) {
            obj.insert(PART.into(), part);
        }
        if let Some((share, path, _)) = &subject {
            obj.insert("subjectBox".into(), json!(share));
            obj.insert("subjectPath".into(), json!(path));
        }
        // Whether the subject reads as a figure over time (silhouette moves read it).
        if !shapes.is_empty() {
            obj.insert("subjectShapes".into(), json!(shapes));
        }
        let for_move = op.get("forMove").filter(|v| !v.is_null()).cloned();
        let drops: Vec<&str> = match (&for_move, output) {
            _ if mended => Vec::new(),
            (Some(_), _) => MOVE_DROPS.to_vec(),
            (None, Output::Subject) => vec!["glow"],
            _ => Vec::new(),
        };
        if let Some(Value::Array(animations)) = obj.get_mut("animations") {
            let before = animations.len();
            animations.retain(|a| {
                !(a["kind"] == "effect" && a["effect"].as_str().is_some_and(|e| drops.contains(&e)))
            });
            glow_kept = for_move.is_none() && animations.len() < before;
        }
        if let Some(for_move) = for_move {
            obj.insert("cutoutFor".into(), for_move);
        }
        *copy = serde_json::from_value(value).map_err(|e| e.to_string())?;
    }
    let mut properties = json!({ "name": cutout_name, "blur": 0, "shadow": null, "isMask": false });
    if mended {
        properties = json!({ "name": cutout_name });
    } else if output == Output::Subject {
        if let Some(log) = &layer.log {
            properties["log"] = json!(log);
        }
    } else if layer.log.is_some() {
        properties["log"] = Value::Null;
    }
    if output != Output::Matte && !mended {
        properties["allowOverlap"] = json!(true);
    }
    let mut steps = vec![
        json!({ "type": "replace_media", "sceneId": scene_id, "layerId": copy_id, "mediaId": new_media.id }),
        json!({ "type": "update_layer", "sceneId": scene_id, "layerId": copy_id, "properties": properties }),
    ];
    // Above the clip's own background, which would hide it.
    let base = (output != Output::Background)
        .then(|| background_of(scene, layer_id))
        .flatten();
    let reference = reference.or(base.filter(|_| replaced.is_none()));
    if let Some(reference) = reference {
        if behind {
            steps.push(json!({ "type": "move_layers", "sceneId": scene_id, "layerIds": [reference], "position": "above", "referenceId": base.unwrap_or(layer_id) }));
        }
        steps.push(json!({ "type": "move_layers", "sceneId": scene_id, "layerIds": [copy_id], "position": "above", "referenceId": reference }));
    }
    let applied = apply_operations(&next, &steps, &ctx).map_err(|e| e.to_string())?;
    next = applied.document;
    if let Some(span) = span {
        with_span(&mut next, scene_id, &copy_id, span);
    }

    let frames = facts["frames"].as_u64().unwrap_or(0);
    let empty = facts["empty"].as_u64().unwrap_or(0);
    let mut note = format!(
        "cut_out \"{name}\": \"{cutout_name}\" plays {} ({engine} engine, {output_name}, {frames} frame{s}, {} s{})",
        copy_record
            .name
            .clone()
            .unwrap_or_else(|| made_name.clone()),
        facts["seconds"].as_f64().unwrap_or(0.0),
        if cached { ", cached" } else { "" },
        output_name = output.name(),
        s = if frames == 1 { "" } else { "s" },
    );
    if let Some(shows) = shows_report(&next, scene_id, &copy_id) {
        note.push_str(&format!("; {shows}"));
    }
    if let Some(first) = facts["range"][0].as_f64() {
        let end = facts["range"][1].as_f64().unwrap_or(first);
        note.push_str(&format!(
            "; only the clip's {}-{} s were cut out (what it plays): an edit that makes it play more cuts out the rest",
            round(first / fps_used, 1),
            round(end / fps_used, 1)
        ));
    }
    if let Some((_, _, report)) = &subject {
        note.push_str(&format!("; {report}"));
        let has_camera = (next.scenes.iter())
            .filter(|s| s.id == scene_id)
            .any(|s| (s.layers.iter()).any(|l| l.layer_type == kino_schema::LayerType::Camera));
        if output != Output::Matte && !has_camera && reference.is_none() {
            note.push_str(
                "; it can leave this shot and stand in a place you draw, with a camera moving through: library {topic:\"guide\", name:\"places\"}, or name:\"drawn-places\" for one solid place with sun and haze",
            );
            if base.is_none() {
                note.push_str(&format!(
                    "; cut_out {{layer:\"{name}\", output:\"background\"}} gives the shot without it, so the two can move, change size and change time apart"
                ));
            }
        }
    }
    if let Some(old) = &replaced {
        note.push_str(&format!(
            "; replaced the cut-out \"{}\"{} (same place, ID and name{}){}",
            old.name,
            if old.engine == engine {
                String::new()
            } else {
                format!(
                    " made with the {} engine by this {engine} one",
                    old.engine
                )
            },
            if kept_span {
                ", and its own Show and Hide"
            } else {
                ""
            },
            if marks.is_empty() {
                ""
            } else {
                "; keep and drop start from Vision's own shape each time, so send every mark again with a new one"
            }
        ));
    }
    // The copy lines up with the layer at every moment it shows; a span outside the layer's own
    // is named.
    if let Some(span) = span {
        let own = shown_spans(layer, scene.duration);
        if let (Some(first), Some(last)) = (own.first(), own.last())
            && (span[0] < first[0] - 0.001 || span[1] > last[1] + 0.001)
        {
            note.push_str(&format!(
                "; the copy shows {}-{} s but \"{name}\" shows {}-{} s: outside that the copy floats over what is under the layer",
                span[0], span[1], first[0], last[1]
            ));
        }
    }
    if let Some(reference) = reference {
        let other = next
            .scenes
            .iter()
            .find(|s| s.id == scene_id)
            .and_then(|s| s.layers.iter().find(|l| l.id == reference))
            .map(|l| label(l).to_string())
            .unwrap_or_else(|| reference.to_string());
        note.push_str(&if behind {
            format!(
                "; \"{other}\" is behind the subject (right above \"{name}\", the cut-out above it)"
            )
        } else {
            format!("; above \"{other}\"")
        });
    }
    if let Some(said) = behind_note.filter(|said| !said.is_empty()) {
        note.push_str(&format!("; {said}"));
    }
    let soft = facts["soft"].as_f64().unwrap_or(0.0);
    if engine == "person" && soft > PERSON_SOFT {
        note.push_str(&format!(
            "; {}% of the person is see-through (a silhouette or a dark figure?): engine:\"subject\" may give a solid one",
            (soft * 100.0).round()
        ));
    }
    let looked = if engine == "person" {
        "person"
    } else {
        "subject"
    };
    let held = facts["held"].as_u64().unwrap_or(0);
    if held > 0 {
        note.push_str(&format!(
            "; Vision lost the {looked} in {held} frame{}: {} there",
            if held == 1 { "" } else { "s" },
            match output {
                Output::Background => "the nearest found shape is taken out",
                _ => "the cut-out holds the nearest found shape",
            }
        ));
    }
    // The frames the file still shows nothing in (a longer gap is the subject gone).
    let blank = facts["blank"].as_u64().unwrap_or(empty);
    if blank > 0 {
        let (at, found) = gaps_words(subject_gaps(&samples).as_ref());
        let there = match output {
            Output::Background => "the picture is left as it is there",
            _ => "the layer is empty there",
        };
        note.push_str(&format!(
            "; no {looked} was found in {blank} of {frames} frames{at}; {there}{found}"
        ));
    }
    let copy = (next.scenes.iter())
        .find(|s| s.id == scene_id)
        .and_then(|s| s.layers.iter().find(|l| l.id == copy_id));
    note.push_str(&cuts_note(&facts, &name, copy, scene.duration));
    if glow_kept {
        note.push_str(&format!(
            "; the glow on \"{name}\" now sits behind the subject (the cut-out has none); add a glow to \"{cutout_name}\" to bloom the subject too"
        ));
    }
    if let Some(picked) = facts.get("picked") {
        note.push_str(&picked_note(picked, copy));
    }
    note.push_str(&repairs_note(&facts["repairs"], copy));
    if output == Output::Background {
        note.push_str(&clean_background::note(
            &facts["filled"],
            &cutout_name,
            &name,
            |second| match copy.filter(|_| video) {
                Some(copy) => kino_anim::playback::media_scene_time(copy, second),
                None => Some(0.0),
            },
        ));
    }
    Ok(Reached {
        document: next,
        notes: vec![note],
    })
}

/// The clip or picture a cut-out is made from.
struct Source {
    /// The layer's name, for the answers.
    name: String,
    file: PathBuf,
    /// The library file it is cut from.
    media_id: String,
    project: String,
    video: bool,
    size: (usize, usize),
    fps: f64,
    frames: usize,
}

enum Cut {
    /// The facts, the library record of the file (none for an outline) and whether it was kept.
    Ready(Value, Option<Box<kino_store::MediaRecord>>, bool),
    /// No subject in any of this many frames.
    Empty(usize),
    /// Not made, or still being made (`still_running`): the words to answer.
    Failed(String),
}

/// The kept cut-out made with the settings `key` that holds every frame of `range` (the whole
/// clip's first, then the shortest part), when its file is still in the library.
fn kept_cut_out(
    svc: &AgentService,
    cache_dir: &Path,
    key: &str,
    range: Option<(usize, usize)>,
) -> Option<(Value, Option<kino_store::MediaRecord>)> {
    let mut names = vec![key.to_string()];
    if let Some((first, end)) = range {
        let mut parts: Vec<(usize, String)> = std::fs::read_dir(cache_dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let file = entry.file_name().into_string().ok()?;
                let name = file.strip_suffix(".json")?;
                let (a, b) = name.strip_prefix(key)?.strip_prefix('-')?.split_once('-')?;
                let (a, b) = (a.parse::<usize>().ok()?, b.parse::<usize>().ok()?);
                (a <= first && b >= end).then(|| (b - a, name.to_string()))
            })
            .collect();
        parts.sort();
        names.extend(parts.into_iter().map(|(_, name)| name));
    }
    names.into_iter().find_map(|name| {
        let text = std::fs::read_to_string(cache_dir.join(format!("{name}.json"))).ok()?;
        let facts: Value = serde_json::from_str(&text).ok()?;
        let record = facts["mediaId"]
            .as_str()
            .and_then(|id| svc.media().read_record(id).ok().flatten());
        (record.is_some() || facts["outline"].is_object()).then_some((facts, record))
    })
}

/// The frames of the clip another shot starts at, from the shots kept with its library record.
async fn clip_cuts(svc: &AgentService, source: &Source) -> Vec<usize> {
    let record = svc.media().read_record(&source.media_id).ok().flatten();
    let Some(record) = record.filter(|_| source.video) else {
        return Vec::new();
    };
    let shots = crate::library_media::file_shots(svc, &record).await;
    let mut cuts: Vec<usize> = (shots.unwrap_or_default().as_array().into_iter().flatten())
        .filter_map(|shot| Some((shot["start"].as_f64()? * source.fps).round() as usize))
        .filter(|cut| *cut > 0 && *cut < source.frames)
        .collect();
    cuts.dedup();
    cuts
}

/// The receipt's words for a clip that cuts to another shot while the copy plays: where, and where
/// it is empty for that, with the call that cuts out the next shot. `clip` is its layer's name.
fn cuts_note(facts: &Value, clip: &str, copy: Option<&Layer>, duration: f64) -> String {
    let fps = facts["fps"].as_f64().unwrap_or(30.0);
    let Some((copy, shown)) = copy.and_then(|l| {
        let shown = kino_anim::playback::shown_range(l, duration)?;
        Some((l, shown))
    }) else {
        return String::new();
    };
    let second = |frame: f64| (frame / fps * 100.0 - 1e-6).ceil() / 100.0;
    // The scene second a frame shows at, when the copy plays it.
    let scene = |frame: f64| {
        kino_anim::playback::media_scene_time(copy, (frame + 0.5) / fps)
            .filter(|t| *t > shown.0 && *t < shown.1)
    };
    let cuts: Vec<String> = (facts["cuts"]["at"].as_array().into_iter().flatten())
        .filter_map(Value::as_f64)
        .filter(|cut| scene(*cut).is_some() && scene(*cut - 1.0).is_some())
        .map(|cut| second(cut).to_string())
        .collect();
    if cuts.is_empty() {
        return String::new();
    }
    let left: Vec<[f64; 2]> =
        serde_json::from_value(facts["cuts"]["left"].clone()).unwrap_or_default();
    let left: Vec<[f64; 2]> = (left.into_iter())
        .filter(|[from, end]| scene(*from).is_some() || scene(*end - 1.0).is_some())
        .collect();
    let more = |n: usize| match n.saturating_sub(MAX_CUTS_SAID) {
        0 => String::new(),
        more => format!(" and {more} more"),
    };
    let mut note = format!(
        "; the clip cuts to another shot at {} s{} of the file",
        cuts[..cuts.len().min(MAX_CUTS_SAID)].join(", "),
        more(cuts.len())
    );
    let Some([from, end]) = left.first() else {
        let shows = if facts["engine"] == "person" {
            ": the people of each are cut out, shot by shot"
        } else {
            ""
        };
        return note + shows;
    };
    let mut empty: Vec<[f64; 2]> = Vec::new();
    for [from, end] in &left {
        match empty.last_mut() {
            Some(last) if last[1] == *from => last[1] = *end,
            _ => empty.push([*from, *end]),
        }
    }
    let spans: Vec<String> = (empty.iter().take(MAX_CUTS_SAID))
        .map(|[from, end]| format!("{}-{}", second(*from), second(*end)))
        .collect();
    // The scene seconds the first of them plays in.
    let at = scene(*from).map_or(shown.0, |t| t - 0.5 / fps);
    let until = scene(*end).map_or(shown.1, |t| t - 0.5 / fps);
    let pick = match facts["picked"].is_object() {
        true => format!(", points:[[x,y]], time:{}", second(*from)),
        false => String::new(),
    };
    note.push_str(&format!(
        "; only the figure's own shot is cut out, the copy is empty at {} s{} of the file. For the next shot: cut_out {{layer:\"{clip}\", at:{}, until:{}{pick}}}",
        spans.join(", "),
        more(empty.len()),
        round(at + 0.004, 2),
        round(until - 0.004, 2)
    ));
    note
}

const MAX_CUTS_SAID: usize = 4;

/// The cut-out of `range` (or the whole clip) made with these settings: the kept one, or a new
/// one, waited for as long as an edit waits.
async fn cut(
    svc: &AgentService,
    source: &Source,
    helper: PathBuf,
    settings: &Value,
    range: Option<(usize, usize)>,
) -> Cut {
    let cache_dir = svc.config().data_dir.join("cache").join("cutout");
    // What was made before kino looked for the clip's cuts is made again when it has some.
    let cuts = clip_cuts(svc, source).await;
    let key = match cuts.is_empty() {
        true => cache_key(settings),
        false => cache_key(&json!([settings, cuts])),
    };
    // A background made while its model was missing is made again once the model is here.
    let kept = kept_cut_out(svc, &cache_dir, &key, range);
    if let Some((facts, record)) = &kept
        && !facts["filled"]["unpainted"].is_string()
    {
        return Cut::Ready(facts.clone(), record.clone().map(Box::new), true);
    }
    let key = match range {
        Some((first, end)) => format!("{key}-{first}-{end}"),
        None => key,
    };
    let mut painter = Err(String::new());
    if settings["output"] == "background" {
        painter = match crate::local_models::ready(&clean_background::PAINTER, svc.config()).await {
            Ok(()) => Ok(svc.config().data_dir.clone()),
            Err(NotYet::Fetching(mb)) => {
                return Cut::Failed(format!(
                    "Kino is fetching the model that paints what no frame shows ({mb} MB, once): send the same call again in a minute."
                ));
            }
            Err(NotYet::Off(why) | NotYet::Failed(why)) => match kept {
                Some((facts, record)) => return Cut::Ready(facts, record.map(Box::new), true),
                None => Err(why),
            },
        };
    }
    let number = |name: &str| settings[name].as_f64().unwrap_or(0.0);
    let points = |value: &Value| -> Vec<[f64; 2]> {
        serde_json::from_value(value.clone()).unwrap_or_default()
    };
    let (edge, made_name) = (&settings["edge"], settings["name"].as_str());
    let total = range.map_or(source.frames, |(first, end)| end - first);
    let plan = Plan {
        svc: svc.clone(),
        job: Job {
            helper,
            source: source.file.clone(),
            target: PathBuf::new(),
            video: source.video,
            size: source.size,
            fps: source.fps,
            total,
            range,
            clip_frames: source.frames,
            figure: (!cuts.is_empty() && settings["engine"] != "person")
                .then(|| settings["figure"].as_u64().unwrap_or(0) as usize),
            cuts,
            engine: if settings["engine"] == "person" {
                "person"
            } else {
                "subject"
            },
            output: Output::named(settings["output"].as_str()),
            grow: number("grow"),
            feather: number("feather"),
            open_edges: number("open"),
            crisp: edge == "crisp",
            refine: number("refine"),
            holes: number("holes"),
            color: hex_color(settings["color"].as_str().unwrap_or("#ffffff")),
            invert: settings["invert"] == true,
            step: settings["outline"][0]
                .as_u64()
                .map_or(OUTLINE_STEP, |s| s as usize),
            points: settings["outline"][1]
                .as_u64()
                .map_or(OUTLINE_POINTS, |p| p as usize),
            pick: settings["pick"].is_array().then(|| Pick {
                points: points(&settings["pick"][0]),
                exclude: points(&settings["pick"][1]),
                time: settings["pick"][2].as_f64().unwrap_or(0.0),
            }),
            marks: kept_marks(&settings["marks"]),
            kept_mattes: Some(KeptMattes::new(svc, settings, source, range)),
            painter,
            progress: Arc::new(AtomicUsize::new(0)),
        },
        check_drawn: edge == "auto" && source.video,
        project: source.project.clone(),
        media_id: source.media_id.clone(),
        name: source.name.clone(),
        made_name: made_name.unwrap_or("cut-out").to_string(),
        saved_path: cache_dir.join(format!("{key}.json")),
        cache_dir,
        key,
    };
    match wait_for(start_or_join(total, plan)).await {
        Waited::Done(Outcome::Ready(facts, record)) => Cut::Ready(facts, record, false),
        Waited::Done(Outcome::Empty(frames)) => Cut::Empty(frames),
        Waited::Done(Outcome::Failed(e)) => Cut::Failed(e),
        Waited::Running(fraction, seconds) => {
            Cut::Failed(still_running(&source.name, fraction, seconds))
        }
    }
}

/// The settings' marks: keep or drop, where, and the clip's frames.
fn kept_marks(marks: &Value) -> Vec<Mark> {
    let read = |mark: &Value| -> Option<Mark> {
        let area = match serde_json::from_value::<Vec<f64>>(mark[1].clone()).ok()?[..] {
            [x, y] => Area::Point([x, y]),
            [x, y, w, h] => Area::Box([x, y, w, h]),
            _ => return None,
        };
        Some(Mark {
            keep: mark[0] == true,
            area,
            frames: serde_json::from_value(mark[2].clone()).unwrap_or((0, usize::MAX)),
            used: false,
        })
    };
    (marks.as_array().into_iter().flatten())
        .filter_map(read)
        .collect()
}

/// The field of a copy that plays a cut-out of a part of its clip: the file, the frames it
/// holds, and the settings that make a longer one.
const PART: &str = "cutoutPart";

/// Why a longer part was not made when nothing in it could be cut out.
const NO_SUBJECT: &str = "no subject was found in it";

fn part_made(media: &str, facts: &Value, settings: &Value, frames: usize) -> Option<Value> {
    let range = facts.get("range").filter(|range| range.is_array())?;
    Some(json!({
        "media": media, "range": range, "fps": facts["fps"], "frames": frames, "settings": settings,
    }))
}

/// Where the subject is while the layer shows: its samples, and (not for a matte) the layer's
/// subjectBox and subjectPath with the words for them.
type Marks = (Vec<Sample>, Option<([f64; 4], Vec<[f64; 5]>, String)>);

fn subject_marks(
    layer: &Layer,
    scene: &kino_schema::Scene,
    facts: &Value,
    output: Output,
    video: bool,
) -> Marks {
    let fps = facts["fps"].as_f64().unwrap_or(30.0);
    let samples = shown_samples(&facts["boxes"], |index| {
        if video {
            kino_anim::playback::media_scene_time(layer, index / fps)
        } else {
            Some(0.0)
        }
    });
    let shown: Vec<(f64, [f64; 4])> = samples
        .iter()
        .filter_map(|s| s.found.map(|b| (s.time, b)))
        .collect();
    let subject = (!matches!(output, Output::Matte | Output::Background) && !shown.is_empty())
        .then(|| subject_report(layer, &shown, scene));
    (samples, subject)
}

/// A copy whose clip was cut out only in part and that now plays more of it (a longer span,
/// another speed, a slip) gets a cut-out of what it plays now. Returns a note for each, or the
/// layer and the words when one is still being made.
pub(crate) async fn grow(
    svc: &AgentService,
    doc: &mut Document,
) -> Result<Vec<String>, (String, String)> {
    let mut notes = Vec::new();
    for s in 0..doc.scenes.len() {
        for l in 0..doc.scenes[s].layers.len() {
            let scene = &doc.scenes[s];
            let layer = &scene.layers[l];
            let Some(part) = layer.extra.get(PART) else {
                continue;
            };
            let media = part["media"].as_str().unwrap_or("");
            let held = |i: usize| part["range"][i].as_u64().map(|n| n as usize);
            let (Some(first), Some(end), Some(fps), Some(frames)) = (
                held(0),
                held(1),
                part["fps"].as_f64().filter(|fps| *fps > 0.0),
                part["frames"].as_u64().map(|n| (n as usize).max(1)),
            ) else {
                continue;
            };
            let Some((from, to)) = kino_anim::playback::shown_range(layer, scene.duration) else {
                continue;
            };
            let played = played_frames(layer, [from, to], fps, frames, 0.0);
            // Another file on the layer is no longer this cut-out.
            if kino_ops::media_id_from_source(&layer.src).as_deref() != Some(media)
                || (played.0 >= first && played.1 <= end)
            {
                continue;
            }
            // This much was tried already and could not be cut out.
            let tried = json!([played.0, played.1]);
            if part["tried"] == tried {
                continue;
            }
            let range = source_frames(layer, [from, to], fps, frames);
            let settings = part["settings"].clone();
            let (id, name) = (layer.id.clone(), label(layer).to_string());
            let seconds = |frame: usize| round(frame as f64 / fps, 1);
            match cut_longer(svc, doc, (s, l), &settings, range, (fps, frames)).await {
                Ok(cuts) => notes.push(format!(
                    "\"{name}\" now plays the clip's {}-{} s, so that part was cut out (it held {}-{} s){cuts}",
                    seconds(played.0),
                    seconds(played.1),
                    seconds(first),
                    seconds(end)
                )),
                Err(e) if still_being_made(&e) => return Err((id, e)),
                Err(e) => {
                    // Asked again it would be the same answer, so later edits do not ask.
                    if e == NO_SUBJECT
                        && let Some(part) = doc.scenes[s].layers[l].extra.get_mut(PART)
                    {
                        part["tried"] = tried;
                    }
                    notes.push(format!(
                        "\"{name}\" now plays the clip's {}-{} s but only {}-{} s are cut out, and the rest could not be ({e}): the layer is empty there",
                        seconds(played.0),
                        seconds(played.1),
                        seconds(first),
                        seconds(end)
                    ));
                }
            }
        }
    }
    Ok(notes)
}

/// Puts the cut-out of `range` in place of the shorter one the layer plays, and says where the clip
/// cuts to another shot.
async fn cut_longer(
    svc: &AgentService,
    doc: &mut Document,
    (s, l): (usize, usize),
    settings: &Value,
    range: Option<(usize, usize)>,
    (fps, frames): (f64, usize),
) -> Result<String, String> {
    let layer = &doc.scenes[s].layers[l];
    let file = svc
        .media()
        .media_path(settings["file"][0].as_str().unwrap_or(""));
    if !file.is_file() {
        return Err("its clip is no longer in the media library".into());
    }
    let probe_file = file.clone();
    let (width, height, _) = tokio::task::spawn_blocking(move || probe_video(&probe_file))
        .await
        .map_err(|e| e.to_string())??;
    let (helper, _, _) = choose_engine(svc, settings["engine"].as_str().unwrap_or("subject"))?;
    let source = Source {
        name: label(layer).to_string(),
        file,
        media_id: settings["file"][0].as_str().unwrap_or("").to_string(),
        project: doc.id.clone(),
        video: true,
        size: analysis_size(width, height),
        fps,
        frames,
    };
    let (facts, record) = match cut(svc, &source, helper, settings, range).await {
        Cut::Ready(facts, record, _) => (facts, record.map(|r| *r)),
        Cut::Empty(_) => return Err(NO_SUBJECT.into()),
        Cut::Failed(e) => return Err(e),
    };
    let media = record
        .as_ref()
        .and_then(uploaded)
        .ok_or("the cut-out's library record could not be read")?;
    let old = kino_ops::media_id_from_source(&layer.src)
        .and_then(|id| svc.media().read_record(&id).ok().flatten())
        .and_then(|record| uploaded(&record));
    let step = json!({
        "type": "replace_media", "sceneId": doc.scenes[s].id, "layerId": layer.id, "mediaId": media.id,
    });
    let ctx = OperationContext {
        media_by_id: old
            .into_iter()
            .chain([media.clone()])
            .map(|m| (m.id.clone(), m))
            .collect(),
        ..Default::default()
    };
    *doc = apply_operations(doc, &[step], &ctx)
        .map_err(|e| e.to_string())?
        .document;
    let scene = &doc.scenes[s];
    let output = Output::named(settings["output"].as_str());
    let (samples, subject) = subject_marks(&scene.layers[l], scene, &facts, output, true);
    let extra = &mut doc.scenes[s].layers[l].extra;
    extra.remove(PART);
    if let Some(part) = part_made(&media.id, &facts, settings, frames) {
        extra.insert(PART.into(), part);
    }
    if let Some((share, path, _)) = subject {
        extra.insert("subjectBox".into(), json!(share));
        extra.insert("subjectPath".into(), json!(path));
        extra.insert("subjectShapes".into(), json!(shape_rows(&samples)));
    }
    let scene = &doc.scenes[s];
    let copy = &scene.layers[l];
    let clip = copy.extra.get(output.clip_field()).and_then(Value::as_str);
    let clip = scene.layers.iter().find(|l| Some(l.id.as_str()) == clip);
    let clip = clip.map_or("", |clip| label(clip));
    Ok(cuts_note(&facts, clip, Some(copy), scene.duration))
}

/// What one cut-out run needs, made in the background so an edit can answer before it is done.
struct Plan {
    svc: AgentService,
    job: Job,
    /// edge "auto" on a clip: crisp when the clip looks drawn (measured only when made).
    check_drawn: bool,
    project: String,
    /// The library file it is cut from.
    media_id: String,
    name: String,
    made_name: String,
    cache_dir: PathBuf,
    saved_path: PathBuf,
    key: String,
}

/// What a finished run gave: the kept facts and the library record of its file (none for an
/// outline), a clip with no subject in any frame (its frame count), or the error to answer.
#[derive(Clone)]
enum Outcome {
    Ready(Value, Option<Box<kino_store::MediaRecord>>),
    Empty(usize),
    Failed(String),
}

/// A cut-out being made: the frames done of about `total`, when it started (after any cut-out
/// before it) and its outcome once finished.
struct Running {
    progress: Arc<AtomicUsize>,
    total: usize,
    began: OnceLock<Instant>,
    finished: tokio::sync::watch::Receiver<Option<Outcome>>,
}

impl Running {
    /// The share done and the seconds it has run (`job.progress()`).
    fn progress(&self) -> (f64, f64) {
        let fraction =
            (self.progress.load(Ordering::Relaxed) as f64 / self.total.max(1) as f64).min(1.0);
        let seconds = self.began.get().map_or(0.0, |t| t.elapsed().as_secs_f64());
        (fraction, seconds)
    }
}

/// The cut-outs being made, by their settings key: a resend while one runs joins it. An entry
/// leaves when its run ends (its file and facts are then kept on disk), so this holds at most the
/// runs queued behind TURNS.
static RUNNING: LazyLock<std::sync::Mutex<HashMap<String, Arc<Running>>>> =
    LazyLock::new(Default::default);

/// How long an edit waits for a cut-out still being made (`waitSeconds`), and past that how
/// long it waits for one whose progress says it is that close to done (`graceSeconds`).
const WAIT_SECONDS: f64 = 50.0;
const GRACE_SECONDS: f64 = 30.0;

#[cfg(test)]
thread_local! {
    /// Tests answer at once instead of waiting 50 s.
    pub(crate) static NO_WAIT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn wait_limits() -> (f64, f64) {
    #[cfg(test)]
    if NO_WAIT.with(std::cell::Cell::get) {
        return (0.0, 0.0);
    }
    let wait = crate::background::patience(Duration::from_secs_f64(WAIT_SECONDS));
    (wait.as_secs_f64(), GRACE_SECONDS)
}

/// Starts the run in the background, or joins the one already making these settings.
fn start_or_join(total: usize, plan: Plan) -> Arc<Running> {
    let mut running = RUNNING.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(found) = running.get(&plan.key) {
        return found.clone();
    }
    let (tell, finished) = tokio::sync::watch::channel(None);
    let run = Arc::new(Running {
        progress: plan.job.progress.clone(),
        total,
        began: OnceLock::new(),
        finished,
    });
    running.insert(plan.key.clone(), run.clone());
    let started = run.clone();
    crate::background::spawn(async move {
        let _turn = TURNS.acquire().await;
        let _ = started.began.set(Instant::now());
        let key = plan.key.clone();
        let outcome = make(plan).await;
        RUNNING
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&key);
        let _ = tell.send(Some(outcome));
    });
    run
}

enum Waited {
    Done(Outcome),
    /// Still being made: the share done and the seconds it has run.
    Running(f64, f64),
}

/// Waits up to 50 s for the run, then up to 30 s more when it says it is that close to done.
async fn wait_for(run: Arc<Running>) -> Waited {
    let (wait, grace) = wait_limits();
    let finished = |seconds: f64| {
        let mut told = run.finished.clone();
        async move {
            let waited = tokio::time::timeout(
                Duration::from_secs_f64(seconds),
                told.wait_for(Option::is_some),
            )
            .await
            .ok()?;
            Some(match waited {
                Ok(outcome) => outcome.clone().unwrap_or(Outcome::Failed(
                    "The cut-out stopped before it was finished.".into(),
                )),
                Err(_) => Outcome::Failed("The cut-out stopped before it was finished.".into()),
            })
        }
    };
    if let Some(outcome) = finished(wait).await {
        return Waited::Done(outcome);
    }
    let (fraction, seconds) = run.progress();
    let more = if fraction > 0.02 {
        seconds / fraction - seconds
    } else {
        f64::INFINITY
    };
    if grace > 0.0
        && more <= grace
        && let Some(outcome) = finished(grace).await
    {
        return Waited::Done(outcome);
    }
    let (fraction, seconds) = run.progress();
    Waited::Running(fraction, seconds)
}

/// "about 20 seconds" under 90 s, else "about 3 minutes" (`roughly`).
fn roughly(seconds: f64) -> String {
    if seconds < 90.0 {
        format!(
            "about {} seconds",
            ((seconds / 10.0).round() * 10.0).max(10.0)
        )
    } else {
        format!("about {} minutes", (seconds / 60.0).round())
    }
}

/// Whether a cut_out's answer is still_running's (`CUTOUT_RUNNING`): the edit puts it off.
pub(crate) fn still_being_made(message: &str) -> bool {
    message.starts_with("the cut-out of \"") && message.contains("\" is still being made (")
}

/// The answer while the cut-out is still being made (nothing was changed; it goes on).
fn still_running(name: &str, fraction: f64, seconds: f64) -> String {
    let left = (fraction > 0.02)
        .then(|| seconds / fraction - seconds)
        .filter(|left| *left != 0.0)
        .map(roughly);
    format!(
        "the cut-out of \"{name}\" is still being made ({}% done{}); nothing was changed. Send the same edit again{}: the finished cut-out is kept, so it then answers at once.",
        (fraction * 100.0).floor(),
        left.as_ref()
            .map_or(String::new(), |l| format!(", {l} left")),
        left.as_ref()
            .map_or(" in a minute".to_string(), |l| format!(" in {l}")),
    )
}

/// One run: the matte, its file into the library and the facts kept under the settings key.
async fn make(plan: Plan) -> Outcome {
    match make_kept(plan).await {
        Ok(outcome) => outcome,
        Err(e) => Outcome::Failed(e),
    }
}

async fn make_kept(plan: Plan) -> Result<Outcome, String> {
    let Plan {
        svc,
        mut job,
        check_drawn,
        project,
        media_id,
        name,
        made_name,
        cache_dir,
        saved_path,
        key: _,
    } = plan;
    let (engine, output, step) = (job.engine, job.output, job.step);
    if check_drawn {
        job.crisp = looks_drawn(&job.source).await;
    }
    let work = svc
        .config()
        .data_dir
        .join("cache")
        .join(format!(".cutout-{}", uuid::Uuid::new_v4()));
    std::fs::create_dir_all(&work).map_err(|e| e.to_string())?;
    job.target = work.join(&made_name);
    let started = Instant::now();
    let (made, job) = match on_blocking(job).await {
        Ok(done) => done,
        Err(e) => {
            let _ = std::fs::remove_dir_all(&work);
            return Err(e);
        }
    };
    if made.frames == 0 {
        let _ = std::fs::remove_dir_all(&work);
        return Err(format!("\"{name}\" has no picture to cut out."));
    }
    let left: usize = made.left.iter().map(|[from, end]| end - from).sum();
    if made.empty + left >= made.frames {
        let _ = std::fs::remove_dir_all(&work);
        return Ok(Outcome::Empty(made.frames));
    }
    let imported = if output == Output::Outline {
        None
    } else {
        Some(
            crate::media_import::import_made_from(
                &svc,
                &job.target,
                &made_name,
                &project,
                &media_id,
            )
            .await,
        )
    };
    let _ = std::fs::remove_dir_all(&work);
    let imported = imported
        .transpose()
        .map_err(|e| e.to_string())?
        .map(|i| i.record);
    let mut facts = json!({
        "format": CUTOUT_FORMAT, "mediaId": imported.as_ref().map(|r| r.id.clone()), "engine": engine,
        "frames": made.frames, "empty": made.empty, "held": made.held, "blank": made.blank, "soft": made.soft,
        "fps": job.fps, "boxes": made.boxes.iter().map(|(i, b, s)| json!([i, b, s])).collect::<Vec<_>>(),
        "seconds": round(started.elapsed().as_secs_f64(), 1),
        "credit": if engine == "subject" { "Apple Vision VNGenerateForegroundInstanceMaskRequest (macOS)" } else { "Apple Vision VNGeneratePersonSegmentationRequest (macOS)" },
    });
    if let Some(picked) = &made.picked {
        facts["picked"] = picked.clone();
    }
    if output != Output::Outline {
        facts["repairs"] = made.repairs.clone();
    }
    if output == Output::Background {
        facts["filled"] = made.filled.clone();
    }
    if let Some((first, end)) = job.range {
        facts["range"] = json!([first, end]);
    }
    if !job.cuts.is_empty() {
        facts["cuts"] = json!({ "at": job.cuts, "left": made.left });
    }
    if output == Output::Outline {
        let rounded = |points: &Vec<[f64; 2]>| {
            points
                .iter()
                .map(|[x, y]| [round(*x, 2), round(*y, 2)])
                .collect::<Vec<_>>()
        };
        facts["outline"] = json!({
            "width": made.outline_size.0, "height": made.outline_size.1, "step": step,
            "frames": made.outline.iter().map(|(i, p)| json!([i, p.as_ref().map(rounded)])).collect::<Vec<_>>(),
        });
    }
    // Made again next time when it cannot be kept.
    let _ = kino_store::atomic::write_atomic_fast(
        &saved_path,
        format!("{facts}\n").as_bytes(),
        kino_store::atomic::FILE_MODE,
    );
    prune(&cache_dir, MAX_CACHED_CUTOUTS);
    Ok(Outcome::Ready(facts, imported.map(Box::new)))
}

/// What an outline layer is made from.
struct OutlineLayer<'a> {
    doc: &'a Document,
    op: &'a Value,
    scene: &'a kino_schema::Scene,
    layer: &'a Layer,
    facts: &'a Value,
    cached: bool,
    engine: &'a str,
    id: &'a str,
    name: &'a str,
    span: Option<[f64; 2]>,
}

/// One traced shape at the scene time Play shows it.
struct Shape {
    time: f64,
    path: Option<String>,
    points: usize,
    share: Option<[f64; 4]>,
}

/// output "outline" (`addOutlineLayer`): a path layer of the subject's edge instead of a media
/// copy. It takes the clip's place, size and turn, and the clip's moves, and its path morphs
/// through the traced shapes at the scene times those frames show (custom animations of up to
/// OUTLINE_KEYS keys each). Where no subject is found the line holds its last shape, and after
/// OUTLINE_HOLD seconds fades out until the subject is back.
fn add_outline_layer(made: &OutlineLayer) -> Result<Reached, String> {
    const OUTLINE_KEYS: usize = 48;
    const OUTLINE_HOLD: f64 = 0.5;
    const OUTLINE_FADE_OUT: f64 = 0.15;
    const OUTLINE_FADE_IN: f64 = 0.08;
    let (layer, scene, id) = (made.layer, made.scene, made.id);
    let traced = &made.facts["outline"];
    let width = traced["width"].as_f64().unwrap_or(1.0).max(1.0);
    let height = traced["height"].as_f64().unwrap_or(1.0).max(1.0);
    let (scale_x, scale_y) = (layer.width / width, layer.height / height);
    let rate = made.facts["fps"].as_f64().unwrap_or(30.0).max(1.0);
    let image = layer.layer_type.as_str() == "image";
    let mut sampled: Vec<Shape> = traced["frames"]
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let index = row[0].as_f64()?;
                    let time = if image {
                        0.0
                    } else {
                        kino_anim::playback::media_scene_time(layer, index / rate)?
                    };
                    let points: Option<Vec<[f64; 2]>> = serde_json::from_value(row[1].clone())
                        .ok()
                        .filter(|p: &Vec<[f64; 2]>| p.len() >= 3);
                    Some(Shape {
                        time: thousandth(time),
                        path: points
                            .as_ref()
                            .map(|p| outline_path_data(p, scale_x, scale_y)),
                        points: points.as_ref().map_or(0, Vec::len),
                        share: points
                            .as_ref()
                            .map(|p| points_box(p, width as usize, height as usize)),
                    })
                })
                .collect()
        })
        .unwrap_or_default();
    sampled.sort_by(|a, b| a.time.total_cmp(&b.time));
    sampled.dedup_by(|later, earlier| later.time <= earlier.time);
    let found: Vec<&Shape> = sampled.iter().filter(|s| s.path.is_some()).collect();
    let Some(first_found) = found.first() else {
        return Err(format!(
            "no outline could be traced for \"{}\": no sampled frame has a subject that Play shows.",
            layer.name
        ));
    };
    // A key just before the next found shape holds the last one over a gap, so the line does not
    // morph across it.
    let mut shapes: Vec<(f64, String)> = Vec::new();
    let mut gaps: Vec<(f64, Option<f64>)> = Vec::new();
    let mut lost: Option<f64> = None;
    for shape in &sampled {
        let Some(path) = &shape.path else {
            if !shapes.is_empty() && lost.is_none() {
                lost = Some(shape.time);
            }
            continue;
        };
        if let Some(lost_at) = lost.take() {
            let held = thousandth(shape.time - 0.001);
            if let Some(last) = shapes.last().cloned()
                && held > last.0
            {
                shapes.push((held, last.1));
            }
            gaps.push((lost_at, Some(shape.time)));
        }
        shapes.push((shape.time, path.clone()));
    }
    if let Some(lost_at) = lost {
        gaps.push((lost_at, None));
    }
    let empty = sampled.len() - found.len();

    let source = serde_json::to_value(layer).map_err(|e| e.to_string())?;
    let mut value = serde_json::to_value(kino_schema::create_layer_with_id(
        kino_schema::LayerType::Path,
        id,
    ))
    .map_err(|e| e.to_string())?;
    for key in crate::line_art::PLACE_KEYS
        .iter()
        .chain(&["opacity", "blendMode"])
    {
        if let Some(v) = source.get(*key).filter(|v| !v.is_null()) {
            value[*key] = v.clone();
        }
    }
    value["name"] = json!(made.name);
    value["cutoutOf"] = json!(layer.id);
    value["allowOverlap"] = json!(true);
    value["path"] = json!(shapes[0].1);
    value["pathBounds"] = json!({ "x": 0, "y": 0, "width": layer.width, "height": layer.height });
    value["fillEnabled"] = json!(false);
    value["stroke"] = json!(
        made.op
            .get("color")
            .and_then(Value::as_str)
            .unwrap_or("#ffffff")
    );
    value["strokeWidth"] = json!(made.op.get("width").and_then(Value::as_f64).unwrap_or(3.0));
    // The line shows only while its clip is drawn.
    if let Some(shows) = kino_ops::helpers::clip_show_window(layer, scene.duration) {
        let mut windows = value["playbackWindows"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        windows.push(serde_json::to_value(shows).map_err(|e| e.to_string())?);
        value["playbackWindows"] = Value::Array(windows);
    }
    // The clip's moves (a push, a slide, a turn, its fades, its Show and Hide) go on the line too,
    // or a pushed clip's subject grows away from its outline.
    let all = source["animations"].as_array().cloned().unwrap_or_default();
    let moves: Vec<Value> = all
        .iter()
        .filter(|a| crate::line_art::moves_only(a))
        .map(|a| {
            let mut copy = a.clone();
            copy["id"] = json!(uuid::Uuid::new_v4().to_string());
            copy
        })
        .collect();
    let others = all
        .iter()
        .any(|a| a["kind"] != "effect" && !crate::line_art::moves_only(a));
    value["animations"] = Value::Array(moves);
    let outline: Layer = serde_json::from_value(value).map_err(|e| e.to_string())?;

    let scene_id = scene.id.as_str();
    let mut steps = vec![json!({
        "type": "move_layers", "sceneId": scene_id, "layerIds": [id], "position": "above",
        "referenceId": made.op.get("referenceId").and_then(Value::as_str).unwrap_or(&layer.id),
    })];
    // One custom animation per run of shapes, each ending where the next begins.
    let mut from = 0;
    while from + 1 < shapes.len() {
        let run = &shapes[from..(from + OUTLINE_KEYS).min(shapes.len())];
        let start = run[0].0;
        let duration = (run[run.len() - 1].0 - start).max(0.001);
        let mut animation = json!({
            "kind": "custom", "start": start, "duration": duration, "easing": "linear",
            "from": { "path": run[0].1 }, "to": { "path": run[run.len() - 1].1 },
        });
        if run.len() > 2 {
            animation["keys"] = run
                .iter()
                .map(|(t, path)| json!({ "t": ((t - start) / duration).min(1.0), "value": { "path": path } }))
                .collect();
        }
        steps.push(json!({ "type": "add_animation", "sceneId": scene_id, "layerId": id, "animation": animation }));
        from += OUTLINE_KEYS - 1;
    }
    // Their ids say they mark lost frames, so a retimed clip moves them too.
    let mut fades = 0;
    let mut fade = |preset: &str, start: f64, duration: f64| -> Result<Value, String> {
        fades += 1;
        let animation = kino_anim::preset_animation(
            preset,
            &outline,
            thousandth(start.max(0.0)),
            format!("{id}.lost-fade-{fades}"),
        )
        .map_err(|e| e.to_string())?;
        let mut animation = serde_json::to_value(animation).map_err(|e| e.to_string())?;
        animation["duration"] = json!(duration);
        Ok(
            json!({ "type": "add_animation", "sceneId": scene_id, "layerId": id, "animation": animation }),
        )
    };
    if first_found.time > sampled[0].time {
        steps.push(fade("fade-in", first_found.time, OUTLINE_FADE_IN)?);
    }
    let mut faded = Vec::new();
    for (lost_at, back) in &gaps {
        if back.is_some_and(|b| b - lost_at <= OUTLINE_HOLD) {
            continue;
        }
        steps.push(fade("fade-out", lost_at + OUTLINE_HOLD, OUTLINE_FADE_OUT)?);
        if let Some(back) = back {
            steps.push(fade("fade-in", *back, OUTLINE_FADE_IN)?);
        }
        faded.push(round(lost_at + OUTLINE_HOLD, 2));
    }
    let mut next = made.doc.clone();
    next.scenes
        .iter_mut()
        .find(|s| s.id == scene_id)
        .ok_or("cut_out needs a scene.")?
        .layers
        .push(outline);
    next = apply_operations(&next, &steps, &OperationContext::default())
        .map_err(|e| e.to_string())?
        .document;
    if let Some(span) = made.span {
        with_span(&mut next, scene_id, id, span);
    }

    let frames = made.facts["frames"].as_u64().unwrap_or(0);
    let most = sampled.iter().map(|s| s.points).max().unwrap_or(0);
    let mut note = format!(
        "cut_out \"{}\": \"{}\" traces the outline ({} engine, outline, {frames} frame{}, {} shapes every {} frames of up to {most} points, {} s{})",
        layer.name,
        made.name,
        made.engine,
        if frames == 1 { "" } else { "s" },
        shapes.len(),
        traced["step"].as_u64().unwrap_or(OUTLINE_STEP as u64),
        made.facts["seconds"].as_f64().unwrap_or(0.0),
        if made.cached { ", cached" } else { "" },
    );
    if let Some(shows) = shows_report(&next, scene_id, id) {
        note.push_str(&format!("; {shows}"));
    }
    let boxes: Vec<(f64, [f64; 4])> = found
        .iter()
        .filter_map(|s| s.share.map(|b| (s.time, b)))
        .collect();
    if !boxes.is_empty() {
        let (_, _, report) = subject_report(layer, &boxes, scene);
        note.push_str(&format!("; {report}"));
    }
    if empty > 0 {
        let looked = if made.engine == "person" {
            "person"
        } else {
            "subject"
        };
        let faded_at = if faded.is_empty() {
            String::new()
        } else {
            format!(
                " (faded out at {} s)",
                faded
                    .iter()
                    .map(f64::to_string)
                    .collect::<Vec<_>>()
                    .join(", ")
            )
        };
        note.push_str(&format!(
            "; no {looked} in {empty} of {} traced frames Play shows: held {OUTLINE_HOLD} s or faded{faded_at}",
            sampled.len()
        ));
    }
    if others {
        note.push_str(&format!(
            "; \"{}\" has animations the outline does not copy (only its moves, scales, turns, fades, shows and hides); add the same ones to it if they change its place",
            layer.name
        ));
    }
    Ok(Reached {
        document: next,
        notes: vec![note],
    })
}

/// A cut-out a move asked for on its own (`optional`, subject left out): with no engine on this
/// computer, no subject in the clip or its file gone, the edit goes on without it and the move
/// falls back (backdrop-flash tints the shot) (`runCutOut`). Any other cut_out is refused.
fn fall_back(doc: &Document, op: &Value, name: &str, error: String) -> Result<Reached, String> {
    if op.get("optional") != Some(&json!(true)) {
        return Err(error);
    }
    let first = error.split('.').next().unwrap_or(&error);
    Ok(Reached {
        document: doc.clone(),
        notes: vec![format!(
            "cut_out \"{name}\": no cut-out made ({first}); the move goes on without it"
        )],
    })
}

/// The run on a blocking thread (it reads and writes pipes for the whole clip).
async fn on_blocking(job: Job) -> Result<(Made, Job), String> {
    tokio::task::spawn_blocking(move || {
        // points: the first pass finds and follows the objects, the second keeps only them.
        // Mattes kept from an earlier run of this clip stand in for both.
        let picked = match (
            job.kept_mattes.as_ref().and_then(KeptMattes::read),
            &job.pick,
        ) {
            (Some(kept), _) => Some(kept),
            (None, Some(pick)) => Some(find_instances(&job, pick)?),
            (None, None) => None,
        };
        let mut made = run_cutout(&job, picked.as_ref())?;
        made.picked = picked
            .filter(|_| job.pick.is_some())
            .map(|p| p.report(job.fps));
        // It is not lost where the clip shows another shot.
        for key in ["lost", "weak"] {
            let Some(spans) = made.picked.as_mut().and_then(|p| p[key].as_array_mut()) else {
                continue;
            };
            let gone = |second: f64| {
                let frame = (second * job.fps).round() as usize;
                made.left
                    .iter()
                    .any(|[from, end]| (*from..*end).contains(&frame))
            };
            spans.retain(|span| !span[0].as_f64().is_some_and(gone));
        }
        Ok((made, job))
    })
    .await
    .map_err(|e| e.to_string())?
}

/// Vision found no subject: behind keeps the text in front and says so; otherwise a refusal with
/// the next step (`nextStep`).
fn no_subject(
    doc: &Document,
    op: &Value,
    scene: &kino_schema::Scene,
    name: &str,
    tried: &[&str],
    frames: usize,
    video: bool,
) -> Result<Reached, String> {
    let engine = tried.last().copied().unwrap_or("subject");
    let looked = if engine == "person" {
        "person"
    } else {
        "subject"
    };
    if op.get("behindText") == Some(&json!(true)) {
        // Only the engines that ran are named ("auto" and "subject" both look for any subject).
        let mut names: Vec<&str> = Vec::new();
        for ran in tried {
            let looked = if *ran == "person" {
                "person"
            } else {
                "subject"
            };
            if !names.contains(&looked) {
                names.push(looked);
            }
        }
        let looked = names.join(" or ");
        let text = op
            .get("referenceId")
            .and_then(Value::as_str)
            .and_then(|id| scene.layers.iter().find(|l| l.id == id))
            .map(|l| label(l).to_string())
            .unwrap_or_else(|| "the text".into());
        return Ok(Reached {
            document: doc.clone(),
            notes: vec![format!(
                "cut_out \"{name}\": no {looked} was found in \"{name}\", so \"{text}\" stays in front"
            )],
        });
    }
    let found = if video {
        format!("Apple Vision found no {looked} in any of its {frames} frames of \"{name}\".")
    } else {
        format!("Apple Vision found no {looked} in the picture of \"{name}\".")
    };
    let next = if engine == "person" {
        " The person engine finds only people; engine:\"subject\" finds any subject."
    } else {
        " Pick a layer whose picture has a clear subject in front of its background (a person, an animal, an object)."
    };
    Err(format!("{found}{next}"))
}

/// A sampled frame of the cut-out at the scene time Play shows it: its box and shape (`shownBoxes`).
struct Sample {
    time: f64,
    found: Option<[f64; 4]>,
    shape: Option<[f64; 2]>,
}

/// The facts' `[index, box, shape]` rows at the scene times `time_of(index)` gives (rows it gives
/// no time are not shown), in time order.
fn shown_samples(rows: &Value, time_of: impl Fn(f64) -> Option<f64>) -> Vec<Sample> {
    let fixed = |value: &Value, n: usize| -> Option<Vec<f64>> {
        let v: Vec<f64> = value.as_array()?.iter().filter_map(Value::as_f64).collect();
        (v.len() == n).then_some(v)
    };
    let mut samples: Vec<Sample> = rows
        .as_array()
        .map(|rows| {
            rows.iter()
                .filter_map(|row| {
                    let time = time_of(row[0].as_f64()?)?;
                    let found = fixed(&row[1], 4).map(|b| [b[0], b[1], b[2], b[3]]);
                    let shape = fixed(&row[2], 2).map(|s| [s[0], s[1]]);
                    Some(Sample { time, found, shape })
                })
                .collect()
        })
        .unwrap_or_default();
    samples.sort_by(|a, b| a.time.total_cmp(&b.time));
    samples
}

/// [[t, cover, straight]] for up to 48 sampled frames with a measured shape, spread over the clip
/// (`shapeRows`).
fn shape_rows(samples: &[Sample]) -> Vec<[f64; 3]> {
    let measured: Vec<(f64, [f64; 2])> = samples
        .iter()
        .filter(|s| s.found.is_some())
        .filter_map(|s| s.shape.map(|shape| (s.time, shape)))
        .collect();
    let count = measured.len().min(48);
    let mut picks: Vec<usize> = (0..count)
        .map(|k| ((k * (measured.len() - 1)) as f64 / (count.max(2) - 1) as f64).round() as usize)
        .collect();
    picks.dedup();
    picks
        .into_iter()
        .map(|i| {
            let (t, [cover, straight]) = measured[i];
            [round(t, 3), cover, straight]
        })
        .collect()
}

/// Where Play shows sampled frames with no subject (`subjectGaps`): up to 4 lost stretches
/// [from, to] (`to` is the next sample with a subject, or the last empty one) and the longest
/// stretch with a subject in every sample, all at 0.01 s.
struct Gaps {
    lost: Vec<[f64; 2]>,
    found: Option<[f64; 2]>,
}

fn subject_gaps(samples: &[Sample]) -> Option<Gaps> {
    if samples.iter().all(|s| s.found.is_some()) {
        return None;
    }
    let at = |t: f64| round(t, 2);
    let (mut lost, mut runs) = (Vec::new(), Vec::new());
    let (mut gap, mut run): (Option<[f64; 2]>, Option<[f64; 2]>) = (None, None);
    for sample in samples {
        if sample.found.is_none() {
            gap.get_or_insert([sample.time, sample.time])[1] = sample.time;
            if let Some(r) = run.take() {
                runs.push(r);
            }
            continue;
        }
        if let Some(g) = gap.take() {
            lost.push([at(g[0]), at(sample.time)]);
        }
        run.get_or_insert([sample.time, sample.time])[1] = sample.time;
    }
    if let Some(g) = gap {
        lost.push([at(g[0]), at(g[1])]);
    }
    runs.extend(run);
    // A stretch of one sample has no length: no move fits on it, so none is given.
    let longest = runs
        .iter()
        .fold(None::<[f64; 2]>, |most, r| match most {
            Some(m) if r[1] - r[0] <= m[1] - m[0] => Some(m),
            _ => Some(*r),
        })
        .map(|r| [at(r[0]), at(r[1])])
        .filter(|r| r[1] > r[0]);
    lost.truncate(4);
    Some(Gaps {
        lost,
        found: longest,
    })
}

/// The empty-frames note's " (Play shows them at ...)" and "; the subject is in every sampled
/// frame from ..." parts.
fn gaps_words(gaps: Option<&Gaps>) -> (String, String) {
    let Some(gaps) = gaps else {
        return (String::new(), String::new());
    };
    let at = if gaps.lost.is_empty() {
        String::new()
    } else {
        let spans: Vec<String> = gaps
            .lost
            .iter()
            .map(|[from, to]| {
                if from == to {
                    format!("{from}")
                } else {
                    format!("{from}-{to}")
                }
            })
            .collect();
        format!(" (Play shows them at {} s)", spans.join(", "))
    };
    let found = gaps.found.map_or(String::new(), |[from, to]| {
        format!(
            "; the subject is in every sampled frame from {from} to {to} s: a move on it fits there (at:{from}, dur:{})",
            round(to - from, 2)
        )
    });
    (at, found)
}

/// The subject's box for the layer and the receipt (`subjectReport`): the share box around every
/// shown frame, up to 24 [t, x0, y0, x1, y1] rows, and the words: box and room in scene pixels.
fn subject_report(
    layer: &Layer,
    shown: &[(f64, [f64; 4])],
    scene: &kino_schema::Scene,
) -> ([f64; 4], Vec<[f64; 5]>, String) {
    let share = [
        shown.iter().map(|s| s.1[0]).fold(f64::INFINITY, f64::min),
        shown.iter().map(|s| s.1[1]).fold(f64::INFINITY, f64::min),
        shown
            .iter()
            .map(|s| s.1[2])
            .fold(f64::NEG_INFINITY, f64::max),
        shown
            .iter()
            .map(|s| s.1[3])
            .fold(f64::NEG_INFINITY, f64::max),
    ];
    let count = PATH_SAMPLES.min(shown.len());
    let mut picks: Vec<usize> = (0..count)
        .map(|k| ((k * (shown.len() - 1)) as f64 / (count.max(2) - 1) as f64).round() as usize)
        .collect();
    picks.dedup();
    let path = picks
        .iter()
        .map(|&i| {
            let (t, b) = shown[i];
            [round(t, 3), b[0], b[1], b[2], b[3]]
        })
        .collect();
    let x = (layer.x + share[0] * layer.width).round();
    let y = (layer.y + share[1] * layer.height).round();
    let w = ((share[2] - share[0]) * layer.width).round();
    let h = ((share[3] - share[1]) * layer.height).round();
    let words = format!(
        "subject box [{x}, {y}, {w}, {h}] px, room left {}, right {}, top {}, bottom {}",
        x.max(0.0),
        (scene.width - x - w).round().max(0.0),
        y.max(0.0),
        (scene.height - y - h).round().max(0.0),
    );
    (share, path, words)
}

#[cfg(test)]
pub(crate) mod call_tests;

#[cfg(test)]
mod tests {
    /// A span of a clip cuts out only what it plays, and frame n of the file is still frame n.
    #[test]
    fn a_short_span_cuts_out_only_its_frames_and_lines_up() {
        use super::*;
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("kino-range-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("mkdir");
        let (clip, out, helper) = (dir.join("in.mp4"), dir.join("out.mp4"), dir.join("helper"));
        // A white 24 px square that moves 4 px a frame, 3 s at 10 fps.
        let made = ffmpeg()
            .args(["-y", "-f", "lavfi", "-i", "color=c=black:s=160x90:r=10:d=3"])
            .args([
                "-f",
                "lavfi",
                "-i",
                "color=c=white:s=24x24:r=10:d=3",
                "-filter_complex",
            ])
            .args(["overlay=x=4*n:y=30", "-pix_fmt", "yuv420p"])
            .arg(&clip)
            .status();
        if !made.is_ok_and(|s| s.success()) {
            eprintln!("skipping: no ffmpeg here");
            return;
        }
        // Stands in for Vision: the matte is each picture's green channel.
        std::fs::write(
            &helper,
            "#!/usr/bin/perl\nbinmode STDIN; binmode STDOUT; $| = 1;\nwhile (read(STDIN, $f, 160*90*4) == 160*90*4) { print pack('C*', map { (unpack('x1 C', $_))[0] } unpack('(a4)*', $f)); }\n",
        )
        .expect("helper");
        std::fs::set_permissions(&helper, std::fs::Permissions::from_mode(0o755)).expect("chmod");

        let mut layer = kino_schema::create_layer(kino_schema::LayerType::Video);
        layer.media_offset = 1.0;
        layer.media_source_duration = 3.0;
        // Scene 0.2-0.4 s plays file 1.2-1.4 s; with the margin that is frames 7 to 20.
        let range = source_frames(&layer, [0.2, 0.4], 10.0, 30).expect("a part");
        assert_eq!(range, (7, 20));
        assert_eq!(source_frames(&layer, [0.0, 2.0], 10.0, 30), Some((5, 30)));
        // A mark is on the frames of its own times only; frame 43 at 24 fps starts at 1.7917 s,
        // which a receipt rounds down to 0.79 s of the scene.
        assert_eq!(marked_frames(&layer, [0.2, 0.21], 10.0), (12, 13));
        assert_eq!(marked_frames(&layer, [0.79, 0.95], 24.0), (43, 47));

        let progress = Arc::new(AtomicUsize::new(0));
        let job = Job {
            helper,
            source: clip,
            target: out.clone(),
            video: true,
            size: (160, 90),
            fps: 10.0,
            total: range.1 - range.0,
            range: Some(range),
            clip_frames: 30,
            cuts: Vec::new(),
            figure: None,
            engine: "subject",
            output: Output::Matte,
            grow: 0.0,
            feather: 0.0,
            open_edges: 0.0,
            crisp: false,
            refine: 0.0,
            holes: 0.0,
            color: [255; 3],
            invert: false,
            step: 1,
            points: 8,
            pick: None,
            marks: Vec::new(),
            painter: Err(String::new()),
            kept_mattes: None,
            progress: progress.clone(),
        };
        let made = run_cutout(&job, None).expect("run");
        assert_eq!((made.frames, progress.load(Ordering::Relaxed)), (13, 13));
        assert_eq!(made.boxes.first().map(|b| b.0), Some(7));
        let grays = |file: &std::path::Path| {
            let decoded = ffmpeg()
                .arg("-i")
                .arg(file)
                .args(["-f", "rawvideo", "-pix_fmt", "gray", "pipe:1"])
                .output();
            decoded.expect("decode").stdout
        };
        let (cut, source) = (grays(&out), grays(dir.join("in.mp4").as_path()));
        assert_eq!(
            (cut.len(), source.len()),
            (160 * 90 * 30, 160 * 90 * 30),
            "the clip's length"
        );
        let left_of =
            |file: &[u8], n: usize| (0..160).find(|x| file[n * 160 * 90 + 42 * 160 + x] > 128);
        let left = |n: usize| left_of(&cut, n);
        for n in [10, 13, 16] {
            let (got, was) = (
                left(n).expect("the square"),
                left_of(&source, n).expect("it"),
            );
            assert!(got.abs_diff(was) <= 2, "frame {n}: {got} for {was}");
        }
        assert_eq!((left(3), left(25)), (None, None));
        // Only the part's 13 pictures and 3 empty ones were made, and it still plays at 10 fps.
        let facts = kino_render_gpu::ffmpeg_pipe::probe_media(&Default::default(), &out);
        let facts = facts.expect("probe");
        assert_eq!((facts.frame_count, facts.fps), (Some(16), Some(10.0)));
        // A later part is read from just before it, and starts on the same picture.
        let late = Job {
            range: Some((22, 25)),
            ..job
        };
        let mut reading = decoder(&late).expect("decoder").stdout.take().expect("out");
        let mut bgra = Vec::new();
        reading.read_to_end(&mut bgra).expect("read");
        assert_eq!(bgra.len(), 3 * 160 * 90 * 4);
        let green = |x: usize| bgra[(42 * 160 + x) * 4 + 1];
        let got = (0..160).find(|x| green(*x) > 128).expect("the square");
        assert!(
            got.abs_diff(left_of(&source, 22).expect("it")) <= 2,
            "{got}"
        );

        // A clip that cuts to another shot at frame 15: only the shot the figure is in is cut out,
        // or the next one when nothing is in it. People are looked for in every shot.
        let mut job = Job {
            range: Some((5, 28)),
            total: 23,
            cuts: vec![15],
            ..late
        };
        let mut shots = |figure| {
            job.figure = figure;
            let made = run_cutout(&job, None).expect("run");
            let cut = grays(&out);
            let lit = |n: usize| cut[n * 160 * 90..][..160 * 90].iter().any(|p| *p > 128);
            ((made.empty, made.left), [6, 14, 15, 27].map(lit))
        };
        let (on, off) = (true, false);
        assert_eq!(shots(Some(0)), ((0, vec![[15, 28]]), [on, on, off, off]));
        assert_eq!(shots(Some(15)), ((0, vec![[5, 15]]), [off, off, on, on]));
        assert_eq!(shots(None), ((0, vec![]), [on, on, on, on]));
        // The receipt says it when the copy plays the cut, with the call for the next shot.
        (layer.media_start, layer.media_duration) = (2.0, 1.5);
        let mut facts = json!({ "fps": 10, "cuts": { "at": [15, 29], "left": [[15, 28]] } });
        let note = |facts: &Value, layer: &Layer| cuts_note(facts, "man", Some(layer), 5.0);
        assert_eq!(
            note(&facts, &layer),
            "; the clip cuts to another shot at 1.5 s of the file; only the figure's own shot is cut out, the copy is empty at 1.5-2.8 s of the file. For the next shot: cut_out {layer:\"man\", at:2.5, until:3.5}"
        );
        facts["picked"] = json!({});
        assert!(note(&facts, &layer).ends_with("until:3.5, points:[[x,y]], time:1.5}"));
        layer.media_duration = 0.5;
        assert_eq!(note(&facts, &layer), "");
        let _ = std::fs::remove_dir_all(&dir);
    }

    use super::*;

    #[test]
    fn sampled_frames_give_shape_rows_and_where_the_subject_is_lost_as_the_original() {
        // Frames 0-24 every 4 at 10 fps, shown from 1 s: lost at 8 and 12, back at 16.
        let b = json!([0.1, 0.1, 0.5, 0.9]);
        let rows = json!([
            [0, b, [0.3, 0.1]],
            [4, b, [0.3, 0.1]],
            [8, null, null],
            [12, null, null],
            [16, b, [0.31, 0.12]],
            [20, b, null],
            [24, b, [0.3, 0.1]]
        ]);
        let samples = shown_samples(&rows, |i| Some(1.0 + i / 10.0));
        let shapes = shape_rows(&samples);
        assert_eq!(
            shapes,
            vec![
                [1.0, 0.3, 0.1],
                [1.4, 0.3, 0.1],
                [2.6, 0.31, 0.12],
                [3.4, 0.3, 0.1]
            ]
        );
        let (at, found) = gaps_words(subject_gaps(&samples).as_ref());
        assert_eq!(at, " (Play shows them at 1.8-2.6 s)");
        assert_eq!(
            found,
            "; the subject is in every sampled frame from 2.6 to 3.4 s: a move on it fits there (at:2.6, dur:0.8)"
        );
        // Every sample found: no gaps.
        assert!(subject_gaps(&samples[..2]).is_none());
    }

    #[test]
    fn behind_orders_engines_by_the_people_scan_as_the_original() {
        let engines = |samples: &[Value], person: bool| -> Vec<String> {
            behind_engines(samples, person, true)
                .into_iter()
                .map(|(engine, why)| format!("{engine}: {why}"))
                .collect()
        };
        // No scan: the person engine, then the subject engine.
        assert_eq!(
            engines(&[], true),
            [
                "person: the clip has no people scan yet (a full check makes one)",
                "subject: the person engine found no one"
            ]
        );
        // One face in three samples: drawn, so only the subject engine.
        let face = json!({ "faces": [{}] });
        let blank = json!({ "people": [], "faces": [] });
        assert_eq!(
            engines(&[face.clone(), blank.clone(), blank], true),
            ["subject: the people scan found a person or face in 1 of 3 samples of the clip"]
        );
        // People in most samples but no person engine here.
        assert_eq!(
            engines(&[face.clone(), face.clone()], false),
            ["subject: the person engine is not available on this computer"]
        );
        let tried = [Pass {
            engine: "person",
            seconds: 1.0,
            found: 0,
            frames: 0,
            none: false,
        }];
        let passes = behind_engines(&[face.clone(), face], true, true);
        assert_eq!(
            behind_note(&tried, &passes, "person", &json!({ "empty": 2 }), "Run"),
            "behind used the person engine (engine:\"subject\" finds any subject): the people scan found a person or face in 2 of 2 samples of \"Run\""
        );
    }
}
