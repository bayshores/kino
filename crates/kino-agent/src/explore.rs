//! `look {mode:"variants", layer, programs:[...]}`: many GPU programs tried on one layer's real
//! frames, on one contact sheet, with nothing saved in the document.
//!
//! Each try is the edit op that would put it on the layer, applied to a copy of the project, so
//! `edit {op:"pick_variant", variant:"V3"}` puts exactly what was seen on the layer. The tries that
//! are refused, do nothing, are blank or copy another are left out and named with the reason; the
//! rest are ordered so the most different come first. The last [`SHEETS_KEPT`] sheets of a project
//! stay pickable.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::{Duration, Instant};

use kino_anim::PROGRAM_EFFECT;
use kino_anim::evaluate::hidden_ranges;
use kino_anim::playback::media_playback_range;
use kino_program::ParamKind;
use kino_quality::SeenProgramHow;
use kino_render_gpu::ffmpeg_pipe::RgbaFrameBuffer;
use kino_render_gpu::look::{
    PAGE_PIXELS, PAGE_WIDTH, TILE_GAP, TILE_LONG_EDGE, compose_sheet, render_single_frame,
};
use kino_render_gpu::{CompositorFrameRenderer, GpuCompositor, RenderFrameOptions};
use kino_schema::{Animation, Document, EffectAnimation, Layer, LayerType, Scene};
use kino_store::AgentCodes;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use sha2::{Digest, Sha256};

use crate::AgentService;
use crate::doc_ops::DocExpansion;
use crate::explore_grow::{Entry, Parent, written_out};
use crate::look::cache_picture;
use crate::look_frames::tile;
use crate::look_plan::sec;
use crate::program_prints::{self, apart, features};
use crate::refs::{RefKind, RefResolver, ref_name};
use crate::stage_media::StageMedia;
use crate::translate::translate_operations;
use crate::types::{AgentError, ToolResponse};

const TRIES_FEWEST: usize = 2;
const TRIES_MOST: usize = 24;
/// Tries made from one range when the entry has no `count`.
const RANGE_TRIES: usize = 6;
const TIMES_MOST: usize = 3;
/// Drawing stops here; tries not drawn by then are named. One GPU program can be very slow.
/// Tests get longer: a machine that draws without a graphics card is slow.
const DRAW_LIMIT: Duration = Duration::from_secs(if cfg!(test) { 180 } else { 20 });

pub(crate) const GRID: (usize, usize) = (24, 14);
/// The most a cell of the frame may change (0 to 1) for a try to count as doing nothing.
pub(crate) const NOTHING: f32 = 0.006;
/// Two tries closer than this share of what they do to the layer are one look.
pub(crate) const COPY: f32 = 0.12;

/// Sheets kept to pick from: the newest of a project, and over all projects.
pub(crate) const SHEETS_KEPT: usize = 4;
const FILES_MOST: usize = 40;
const BYTES_MOST: u64 = 32 * 1024 * 1024;

pub(crate) fn bad(text: impl Into<String>) -> AgentError {
    AgentError::InvalidInput(text.into())
}

pub(crate) fn short(text: &str) -> String {
    let line = text.lines().next().unwrap_or_default();
    match line.char_indices().nth(200) {
        Some((at, _)) => format!("{}...", &line[..at]),
        None => line.to_string(),
    }
}

// ---- the tries an entry asks for -----------------------------------------------------------

/// One program or setting to try.
struct Try {
    label: String,
    op: Value,
    /// It changes the program that is on the layer, so it is compared with the layer without it.
    changes: bool,
}

/// The layer's own program that ranges sample and `anim` names.
struct Current {
    id: String,
    effect: EffectAnimation,
}

fn current_program(layer: &Layer, anim: Option<&str>) -> Option<Current> {
    fn walk<'a>(animations: &'a [Animation], found: &mut Vec<&'a EffectAnimation>) {
        for animation in animations {
            match animation {
                Animation::Effect(e) if e.effect == PROGRAM_EFFECT => found.push(e),
                Animation::Composed(group) => walk(&group.animations, found),
                _ => {}
            }
        }
    }
    let mut found = Vec::new();
    walk(&layer.animations, &mut found);
    let effect = match anim {
        Some(id) => found.into_iter().find(|e| e.id == id),
        None => found.pop(),
    }?;
    Some(Current {
        id: effect.id.clone(),
        effect: effect.clone(),
    })
}

/// One setting that varies: numbers from low to high, or values to choose from.
enum Vary {
    Range(f64, f64),
    Choices(Vec<Value>),
}

impl Vary {
    /// `[0, 4]` is a range; any other list is its values. Anything else stays fixed.
    fn of(value: &Value) -> Option<Self> {
        let list = value.as_array().filter(|list| !list.is_empty())?;
        if let [a, b] = list.as_slice()
            && let (Some(a), Some(b)) = (a.as_f64(), b.as_f64())
        {
            return Some(Self::Range(a, b));
        }
        Some(Self::Choices(list.clone()))
    }

    /// The value `share` (0 to 1) of the way along.
    fn at(&self, share: f64) -> Value {
        match self {
            Self::Range(low, high) => json!(neat(low + (high - low) * share, high - low)),
            Self::Choices(list) => {
                list[((share * list.len() as f64) as usize).min(list.len() - 1)].clone()
            }
        }
    }
}

/// `value` with no more digits than a thousandth of `span` needs.
fn neat(value: f64, span: f64) -> f64 {
    let digits = (3.0 - span.abs().max(1e-9).log10().floor()).clamp(0.0, 9.0) as i32;
    let by = 10_f64.powi(digits);
    (value * by).round() / by
}

/// Where try `index` of `count` sits for each varied setting. One range goes evenly from end to
/// end. Several are spread over their whole space without lining up (the additive sequence of the
/// generalized golden ratio), so few tries cover it better than a grid would.
fn shares(index: usize, count: usize, settings: usize) -> Vec<f64> {
    if settings == 1 {
        return vec![index as f64 / (count.max(2) - 1) as f64];
    }
    let mut root = 1.5_f64;
    for _ in 0..40 {
        root = (1.0 + root).powf(1.0 / (settings as f64 + 1.0));
    }
    (1..=settings)
        .map(|n| (0.5 + (index as f64 + 1.0) * root.powi(-(n as i32))).fract())
        .collect()
}

fn setting_words(settings: &Map<String, Value>, varied: &[(String, Vary)]) -> String {
    varied
        .iter()
        .filter_map(|(name, _)| {
            let value = settings.get(name)?;
            let word = value
                .as_str()
                .map_or_else(|| value.to_string(), String::from);
            Some(format!("{name} {word}"))
        })
        .collect::<Vec<_>>()
        .join(", ")
}

const ENTRY_FIELDS: [&str; 12] = [
    "code", "grow", "params", "inputs", "models", "data", "name", "count", "start", "duration",
    "from", "easing",
];

/// The tries of every entry, in the order given.
fn tries_of(
    entries: &[Entry],
    scene: &Scene,
    layer: &Layer,
    current: Option<&Current>,
    replace: bool,
) -> Result<Vec<Try>, AgentError> {
    let mut out = Vec::new();
    for (index, (entry, story)) in entries.iter().enumerate() {
        let nth = index + 1;
        let entry = entry.as_object().ok_or_else(|| {
            bad(format!(
                "programs {nth} is not an object: give {{code, params?, inputs?}} or {{params:{{heat:[0,4]}}}}."
            ))
        })?;
        if let Some(extra) = entry.keys().find(|k| !ENTRY_FIELDS.contains(&k.as_str())) {
            return Err(bad(format!(
                "programs {nth} has no field \"{extra}\". Its fields: {}.",
                ENTRY_FIELDS.join(", ")
            )));
        }
        let code = entry.get("code").and_then(Value::as_str);
        let on = match (code, current) {
            (None, None) => {
                return Err(bad(format!(
                    "programs {nth} has no code and {} runs no program whose settings could be sampled. Give code, or add one first.",
                    layer.name
                )));
            }
            (None, Some(on)) => Some(on),
            (Some(_), on) => on.filter(|_| replace),
        };
        let given = entry
            .get("params")
            .and_then(Value::as_object)
            .cloned()
            .unwrap_or_default();
        if code.is_none() && given.is_empty() {
            return Err(bad(format!(
                "programs {nth} needs code, or params with what to sample, such as {{params:{{heat:[0,4]}}}}."
            )));
        }
        let varied: Vec<(String, Vary)> = given
            .iter()
            .filter_map(|(name, value)| Some((name.clone(), Vary::of(value)?)))
            .collect();
        let count = match (entry.get("count").and_then(Value::as_u64), &varied[..]) {
            (_, []) => 1,
            (Some(count), _) => (count as usize).clamp(1, TRIES_MOST),
            (None, [(_, Vary::Choices(list))]) => list.len(),
            (None, _) => RANGE_TRIES,
        };
        let name = entry
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|n| !n.is_empty());
        for turn in 0..count {
            let mut settings = given.clone();
            for ((name, vary), share) in varied.iter().zip(shares(turn, count, varied.len())) {
                settings.insert(name.clone(), vary.at(share));
            }
            let words = setting_words(&settings, &varied);
            let label = match (name, words.is_empty()) {
                _ if story.is_some() => story.clone().unwrap_or_default(),
                (Some(name), true) => name.to_string(),
                (Some(name), false) => format!("{name}: {words}"),
                (None, false) => words,
                (None, true) if code.is_none() => settings
                    .iter()
                    .map(|(name, value)| format!("{name} {value}"))
                    .collect::<Vec<_>>()
                    .join(", "),
                (None, true) => format!("program {nth}"),
            };
            let mut op = match on {
                Some(on) => {
                    let mut change = json!({ "params": settings });
                    for key in [
                        "code", "inputs", "models", "data", "name", "start", "duration", "from",
                        "easing",
                    ] {
                        if let Some(value) = entry.get(key) {
                            change[key] = value.clone();
                        }
                    }
                    json!({ "op": "update_animation", "animation": on.id, "properties": change })
                }
                None => {
                    let mut op = json!({ "op": "add_animation", "effect": PROGRAM_EFFECT, "params": settings });
                    for key in [
                        "code", "inputs", "models", "data", "name", "start", "duration", "from",
                        "easing",
                    ] {
                        if let Some(value) = entry.get(key) {
                            op[key] = value.clone();
                        }
                    }
                    op
                }
            };
            op["layer"] = json!(layer.id);
            op["scene"] = json!(scene.id);
            out.push(Try {
                label,
                op,
                changes: on.is_some(),
            });
        }
    }
    if !(TRIES_FEWEST..=TRIES_MOST).contains(&out.len()) {
        return Err(bad(format!(
            "programs makes {} tries; a sheet takes {TRIES_FEWEST} to {TRIES_MOST}. Give more entries, a range such as params:{{heat:[0,4]}}, or a smaller count.",
            out.len()
        )));
    }
    Ok(out)
}

// ---- which moments -------------------------------------------------------------------------

/// Three moments spread over the time the layer is on screen, inside `from..to`.
fn moments(scene: &Scene, layer: &Layer, from: f64, to: f64) -> Vec<f64> {
    const LOOKED: usize = 48;
    let hidden = hidden_ranges(&layer.animations, scene.duration);
    let plays = if matches!(layer.layer_type, LayerType::Video) {
        media_playback_range(layer, scene.duration).map(|range| (range.start, range.end))
    } else {
        None
    };
    let shown = |t: &f64| {
        hidden.iter().all(|(a, b)| *t < *a || *t >= *b)
            && plays.is_none_or(|(a, b)| *t >= a && *t < b)
    };
    let spread = |from: f64, to: f64| -> Vec<f64> {
        (0..LOOKED)
            .map(|i| from + (to - from) * (i as f64 + 0.5) / LOOKED as f64)
            .filter(shown)
            .collect()
    };
    let mut on = spread(from, to);
    if on.is_empty() {
        on = spread(0.0, scene.duration);
    }
    if on.is_empty() {
        on = vec![scene.duration / 2.0];
    }
    let mut times: Vec<f64> = [0.2, 0.5, 0.85]
        .iter()
        .map(|share| sec(on[((on.len() - 1) as f64 * share).round() as usize]))
        .collect();
    times.dedup();
    times
}

fn asked_times(input: &Value, scene: &Scene) -> Result<Option<Vec<f64>>, AgentError> {
    let Some(given) = input.get("times").filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let list: Option<Vec<f64>> = given
        .as_array()
        .map(|list| list.iter().map_while(Value::as_f64).collect());
    let whole = given.as_array().map_or(0, Vec::len);
    match list {
        Some(mut times)
            if (1..=TIMES_MOST).contains(&whole)
                && times.len() == whole
                && times.iter().all(|t| (0.0..=scene.duration).contains(t)) =>
        {
            times.sort_by(f64::total_cmp);
            times.dedup();
            Ok(Some(times))
        }
        _ => Err(bad(format!(
            "times is 1 to {TIMES_MOST} scene seconds from 0 to {}, such as [0.5, 1.5, 3].",
            sec(scene.duration)
        ))),
    }
}

// ---- drawing and judging -------------------------------------------------------------------

/// Frames of one document at every moment drawn so far.
#[derive(Default)]
pub(crate) struct Drawn {
    pub frames: Vec<RgbaFrameBuffer>,
    pub features: Vec<f32>,
    pub problem: Option<String>,
}

/// The largest mean change in any cell of the frame, over the moments both have.
pub(crate) fn most_changed(a: &Drawn, b: &Drawn) -> f32 {
    let (columns, rows) = GRID;
    let mut most = 0.0_f32;
    for (a, b) in a.frames.iter().zip(&b.frames) {
        let (w, h) = (a.width as usize, a.height as usize);
        let mut sums = vec![(0_u32, 0_u32); columns * rows];
        for (i, (p, q)) in a
            .data
            .as_chunks::<4>()
            .0
            .iter()
            .zip(b.data.as_chunks::<4>().0)
            .enumerate()
        {
            let cell = &mut sums[(i / w) * rows / h * columns + (i % w) * columns / w];
            cell.0 += (0..3).map(|c| u32::from(p[c].abs_diff(q[c]))).sum::<u32>();
            cell.1 += 3;
        }
        for (sum, count) in sums {
            most = most.max(sum as f32 / (255.0 * count.max(1) as f32));
        }
    }
    most
}

/// Every pixel nearly one color, in every frame.
pub(crate) fn flat(drawn: &Drawn) -> bool {
    drawn.frames.iter().all(|frame| {
        (0..3).all(|c| {
            let (low, high) = frame
                .data
                .as_chunks::<4>()
                .0
                .iter()
                .fold((255_u8, 0_u8), |(low, high), p| {
                    (low.min(p[c]), high.max(p[c]))
                });
            high.saturating_sub(low) <= 3
        })
    })
}

pub(crate) fn draw_into(
    drawn: &mut Drawn,
    compositor: &mut GpuCompositor,
    media: &StageMedia,
    doc: &Document,
    scene: &Scene,
    time: f64,
    hide: &[String],
) {
    let options = RenderFrameOptions {
        fps: doc.fps.map(|r| r.as_f64()).unwrap_or(30.0),
        hide: hide.to_vec(),
        ..RenderFrameOptions::default()
    };
    let mut renderer =
        CompositorFrameRenderer::new(compositor, doc, scene.id.clone(), options, Some(media));
    match render_single_frame(
        &mut renderer,
        time,
        scene.width,
        scene.height,
        TILE_LONG_EDGE,
    ) {
        Ok(frame) => {
            drawn.features.extend(features(&frame, GRID));
            drawn.frames.push(frame);
        }
        Err(e) => drawn.problem = Some(e.to_string()),
    }
}

/// A try whose document could be made.
struct Made {
    label: String,
    op: Value,
    doc: Document,
    changes: bool,
}

struct Dropped {
    label: String,
    why: String,
}

/// What a sheet needs to be drawn, away from the async runtime.
struct Job {
    media: StageMedia,
    data_dir: PathBuf,
    project_id: String,
    rev: u64,
    now: Arc<Document>,
    /// The project without the program that some tries change.
    without: Option<Document>,
    scene: Scene,
    layer: Layer,
    layer_name: String,
    times: Vec<f64>,
    made: Vec<Made>,
    dropped: Vec<Dropped>,
    past: Vec<program_prints::Past>,
    asked_edge: Option<u32>,
}

/// Columns and tile size of a sheet of `groups` rows of `times` tiles that stays in one page.
pub(crate) fn sheet_plan(groups: usize, times: usize, aspect: f64, edge: u32) -> (usize, u32, u32) {
    let mut best = (times, 0_u32, 0_u32);
    for across in 1..=groups {
        let columns = across * times;
        let rows = groups.div_ceil(across);
        let gaps = f64::from(TILE_GAP) * (columns as f64 - 1.0);
        let by_width = (f64::from(PAGE_WIDTH) - gaps) / columns as f64;
        let by_area =
            (PAGE_PIXELS as f64 * aspect / (columns * rows) as f64).sqrt() - f64::from(TILE_GAP);
        // No side of the page may pass its width: agents see a longer picture scaled down.
        let by_height = (f64::from(PAGE_WIDTH) / rows as f64 - f64::from(TILE_GAP)) * aspect;
        let longest = f64::from(edge) * aspect.min(1.0);
        let w = by_width.min(by_area).min(by_height).min(longest);
        let w = w.max(16.0).floor();
        // The same size over fewer rows is easier to read across.
        if w as u32 >= best.1 {
            best = (columns, w as u32, (w / aspect).floor().max(16.0) as u32);
        }
    }
    best
}

/// The try furthest from everything already placed comes next, starting from the layer as it is.
pub(crate) fn most_different_first(now: &[f32], tries: &[&[f32]]) -> Vec<usize> {
    let mut near: Vec<f32> = tries.iter().map(|t| apart(t, now)).collect();
    let mut order = Vec::with_capacity(tries.len());
    while order.len() < tries.len() {
        let next = (0..tries.len())
            .filter(|i| !order.contains(i))
            .max_by(|a, b| near[*a].total_cmp(&near[*b]).then(b.cmp(a)))
            .expect("one is left");
        order.push(next);
        for (i, near) in near.iter_mut().enumerate() {
            *near = near.min(apart(tries[i], tries[next]));
        }
    }
    order
}

fn program_of(made: &Made, scene_id: &str, layer_id: &str) -> Option<EffectAnimation> {
    let layer = made
        .doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)?
        .layers
        .iter()
        .find(|l| l.id == layer_id)?;
    let id = made.op.get("animationId").and_then(Value::as_str);
    current_program(layer, id).map(|c| c.effect)
}

impl Job {
    fn run(mut self) -> Result<ToolResponse, AgentError> {
        let started = Instant::now();
        let mut compositor = self.media.compositor(&self.now)?;
        let codes = self.made.iter().filter_map(|made| {
            let asked = program_of(made, &self.scene.id, &self.layer.id);
            asked.and_then(|fx| fx.code)
        });
        let codes: Vec<String> = codes.collect();
        let space = self.scene.color_space;
        compositor.build_programs(codes.iter().map(String::as_str), space);
        let hide = [self.layer.id.clone()];
        let (mut now, mut hidden, mut without) =
            (Drawn::default(), Drawn::default(), Drawn::default());
        let mut drawn: Vec<Drawn> = self.made.iter().map(|_| Drawn::default()).collect();
        // Moments outside, tries inside: a clip then opens its file once and only moves forward.
        for time in &self.times {
            for (one, doc, hide) in [
                (&mut now, Some(&*self.now), &[][..]),
                (&mut hidden, Some(&*self.now), &hide[..]),
                (&mut without, self.without.as_ref(), &[][..]),
            ] {
                if let Some(doc) = doc {
                    draw_into(
                        one,
                        &mut compositor,
                        &self.media,
                        doc,
                        &self.scene,
                        *time,
                        hide,
                    );
                    if let Some(problem) = one.problem.take() {
                        return Err(AgentError::Internal(problem));
                    }
                }
            }
            for (one, made) in drawn.iter_mut().zip(&self.made) {
                if one.problem.is_none() && started.elapsed() < DRAW_LIMIT {
                    draw_into(
                        one,
                        &mut compositor,
                        &self.media,
                        &made.doc,
                        &self.scene,
                        *time,
                        &[],
                    );
                }
            }
        }

        // The moments every try that draws at all reached.
        let reached = drawn
            .iter()
            .filter(|one| one.problem.is_none() && !one.frames.is_empty())
            .map(|one| one.frames.len())
            .min()
            .unwrap_or(0);
        let cells = GRID.0 * GRID.1 * 4;
        for one in drawn
            .iter_mut()
            .chain([&mut now, &mut hidden, &mut without])
        {
            one.frames.truncate(reached.max(1));
            one.features.truncate(reached.max(1) * cells);
        }
        self.times.truncate(reached.max(1));

        let layer_shows = most_changed(&now, &hidden) >= NOTHING
            || (self.without.is_some() && most_changed(&without, &hidden) >= NOTHING);
        let mut kept: Vec<(Made, Drawn, f32)> = Vec::new();
        for (made, one) in std::mem::take(&mut self.made).into_iter().zip(drawn) {
            let plain = if made.changes { &without } else { &now };
            let does = apart(&one.features, &plain.features);
            let why = if let Some(problem) = &one.problem {
                Some(short(problem))
            } else if one.frames.is_empty() {
                Some(format!(
                    "not drawn: the sheet stops after {} s",
                    DRAW_LIMIT.as_secs()
                ))
            } else if most_changed(&one, plain) < NOTHING {
                Some("does nothing at these times".to_string())
            } else if layer_shows && most_changed(&one, &hidden) < NOTHING {
                Some("blank: the layer is gone".to_string())
            } else if flat(&one) && !flat(&now) {
                Some("blank: the whole frame is one color".to_string())
            } else if made.changes
                && apart(&one.features, &now.features)
                    < COPY * does.max(apart(&now.features, &without.features))
            {
                Some("a near copy of what is on the layer now".to_string())
            } else {
                kept.iter()
                    .find(|(_, other, strength)| {
                        apart(&one.features, &other.features) < COPY * does.max(*strength)
                    })
                    .map(|(other, ..)| format!("a near copy of {}", other.label))
            };
            match why {
                Some(why) => self.dropped.push(Dropped {
                    label: made.label,
                    why,
                }),
                None => kept.push((made, one, does)),
            }
        }
        if kept.is_empty() {
            let hint = if layer_shows {
                ""
            } else {
                " The layer itself is not visible at these times; give others with times:[...]."
            };
            return Err(bad(format!(
                "None of the programs is worth a tile at {}.{hint} {}",
                self.time_words(),
                self.dropped_words()
            )));
        }

        let seen = self.seen(&mut compositor, &kept);
        let all: Vec<&[f32]> = kept.iter().map(|(_, one, _)| &one.features[..]).collect();
        let mut order = most_different_first(&now.features, &all);
        // One that a recent video used goes last, whatever it looks like next to the others.
        order.sort_by_key(|i| seen[*i].is_some());

        let aspect = self.scene.width / self.scene.height;
        let edge = self.asked_edge.unwrap_or(TILE_LONG_EDGE);
        let (columns, w, h) = sheet_plan(kept.len() + 1, self.times.len(), aspect, edge);
        let mut tiles = Vec::new();
        for (group, one) in std::iter::once(&now)
            .chain(order.iter().map(|i| &kept[*i].1))
            .enumerate()
        {
            let code = match group {
                0 => "NOW".to_string(),
                n => format!("V{n}"),
            };
            for (frame, time) in one.frames.iter().zip(&self.times) {
                tiles.push(tile(frame.clone(), format!("{code} {time}s"), (w, h))?);
            }
        }
        let page = compose_sheet(&tiles, columns, w, h)?;
        let path = cache_picture(
            &self.data_dir,
            &self.project_id,
            "variants",
            self.rev,
            &page,
        )?;

        let mut variants = Vec::new();
        let mut words = Vec::new();
        for (n, i) in order.iter().enumerate() {
            let (made, ..) = &kept[*i];
            let code = format!("V{}", n + 1);
            let mut listed = json!({ "variant": code, "label": made.label });
            let mut line = format!("{code} {}", made.label);
            if let Some((how, name, project)) = &seen[*i] {
                line.push_str(&format!(" ({} \"{name}\" in \"{project}\")", how.words()));
                listed["seen"] = json!({ "how": how.words(), "program": name, "video": project });
            }
            words.push(line);
            variants.push((listed, made));
        }
        let sheet = keep_sheet(
            &self.data_dir,
            &self.project_id,
            Sheet {
                sheet: 0,
                rev: self.rev,
                scene: self.scene.id.clone(),
                layer: self.layer.id.clone(),
                variants: variants
                    .iter()
                    .enumerate()
                    .map(|(n, (_, made))| KeptTry {
                        variant: format!("V{}", n + 1),
                        label: made.label.clone(),
                        op: made.op.clone(),
                        ops: Vec::new(),
                    })
                    .collect(),
            },
            SHEETS_KEPT,
        )?;
        let repeats = seen.iter().flatten().count();
        let mut text = format!(
            "variants sheet {sheet}: {} on {}, each at {}, the most different first (nothing saved): {}.",
            crate::viewer::plural(kept.len(), "program"),
            self.layer_name,
            self.time_words(),
            words.join("; ")
        );
        if repeats > 0 {
            text.push_str(&format!(" Repeats of a recent video come last: {repeats}."));
        }
        if !self.dropped.is_empty() {
            text.push_str(&format!(" {}", self.dropped_words()));
        }
        text.push_str(" edit {op:\"pick_variant\", variant:\"V1\"} puts one on the layer.");
        let data = json!({
            "mode": "variants",
            "rev": self.rev,
            "sheet": sheet,
            "layer": self.layer_name,
            "times": self.times,
            "variants": variants.into_iter().map(|(listed, _)| listed).collect::<Vec<_>>(),
            "dropped": self.dropped.iter().map(|d| json!({ "label": d.label, "why": d.why })).collect::<Vec<_>>(),
            "path": path,
            "width": page.width,
            "height": page.height,
        });
        Ok(ToolResponse::ok(data, text))
    }

    fn time_words(&self) -> String {
        let times: Vec<String> = self.times.iter().map(f64::to_string).collect();
        format!("{} s", times.join(", "))
    }

    fn dropped_words(&self) -> String {
        let lines: Vec<String> = self
            .dropped
            .iter()
            .map(|d| format!("{}: {}", d.label, d.why))
            .collect();
        format!("Left out: {}.", lines.join("; ").trim_end_matches('.'))
    }

    /// For each kept try, the recent video's program it repeats.
    fn seen(
        &self,
        compositor: &mut GpuCompositor,
        kept: &[(Made, Drawn, f32)],
    ) -> Vec<Option<(SeenProgramHow, String, String)>> {
        if self.past.is_empty() {
            return kept.iter().map(|_| None).collect();
        }
        kept.iter()
            .map(|(made, ..)| {
                let effect = program_of(made, &self.scene.id, &self.layer.id)?;
                // A program the card cannot draw is still compared by its code.
                let look = program_prints::any_look(&self.past)
                    .then(|| program_prints::looks(compositor, &[&effect]).ok())
                    .flatten()
                    .and_then(|mut looks| looks.pop().flatten());
                let (how, name, project) =
                    program_prints::seen(&self.past, &effect, look.as_deref())?;
                Some((how, name.to_string(), project.to_string()))
            })
            .collect()
    }
}

/// `look {mode:"variants", layer, programs?, anim?, times?, width?, scene?}`.
pub(crate) async fn look_programs(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: Arc<Document>,
    scene: &Scene,
    codes: &AgentCodes,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let mut entries = match &input["programs"] {
        Value::Null => crate::explore_grow::alone(),
        given => given.as_array().cloned().ok_or_else(|| {
            bad("programs is a list: [{grow:true, count?}, {code, params?, inputs?, name?}, {params:{heat:[0,4]}, count?}].")
        })?,
    };
    for one in &mut entries {
        crate::program_models::resolve_models(svc.media(), codes, one).map_err(bad)?;
    }
    let resolver = RefResolver::new(&doc, codes);
    let named = |key: &str, kind: RefKind| -> Result<Option<String>, AgentError> {
        input
            .get(key)
            .and_then(Value::as_str)
            .filter(|raw| !raw.trim().is_empty())
            .map(|raw| resolver.resolve(raw, kind).map_err(|e| bad(e.to_string())))
            .transpose()
    };
    let layer_id = named("layer", RefKind::Layer)?
        .ok_or_else(|| bad("Trying programs needs layer: the layer to draw them on."))?;
    let anim = input
        .get("anim")
        .and_then(Value::as_str)
        .filter(|raw| !raw.trim().is_empty())
        .map(|raw| {
            resolver
                .resolve_animation(raw, Some(&layer_id))
                .map_err(|e| bad(e.to_string()))
        })
        .transpose()?;
    let (scene, layer) = doc
        .scenes
        .iter()
        .find_map(|s| Some((s, s.layers.iter().find(|l| l.id == layer_id)?)))
        .ok_or_else(|| bad(format!("{layer_id} is not a layer of {}.", scene.name)))?;
    let layer_name = ref_name(&layer.id, codes);
    let current = current_program(layer, anim.as_deref());
    if anim.is_some() && current.is_none() {
        return Err(bad(format!(
            "anim names no GPU program on {layer_name}; leave it out to add programs to the layer."
        )));
    }
    let sheets = read_sheets(&sheets_file(&svc.config().data_dir, project_id));
    let entries = written_out(
        &entries,
        scene,
        layer,
        fresh_seed(project_id, &layer.id, &sheets),
        &|wanted| {
            let mut from = parent(wanted, &sheets, current.as_ref(), &layer_name)?;
            // What grows from it is a text of its own, which names none of the project's pieces.
            from.code = kino_ops::whole_code(&doc, &from.code);
            Ok(from)
        },
    )
    .map_err(bad)?;
    if let Some(current) = &current {
        check_ranges(&entries, current)?;
    }
    let tries = tries_of(&entries, scene, layer, current.as_ref(), anim.is_some())?;

    let (mut made, mut dropped) = (Vec::new(), Vec::new());
    for one in tries {
        let mut resolver = RefResolver::new(&doc, codes);
        let applied = translate_operations(&doc, &mut resolver, &scene.id, &[one.op])
            .map_err(|e| e.message)
            .and_then(|translated| {
                kino_ops::apply_operations(
                    &doc,
                    &translated.operations,
                    &kino_ops::OperationContext::default(),
                )
                .map(|applied| (translated.operations, applied.document))
                .map_err(|e| e.to_string())
            });
        match applied {
            Ok((mut ops, doc)) if ops.len() == 1 => made.push(Made {
                label: one.label,
                op: ops.remove(0),
                doc,
                changes: one.changes,
            }),
            Ok(_) => dropped.push(Dropped {
                label: one.label,
                why: "is more than one change".to_string(),
            }),
            Err(why) => {
                let why = why.replacen("operation error: ", "", 1).replacen(
                    &format!("The program on {}: ", layer.name),
                    "",
                    1,
                );
                dropped.push(Dropped {
                    label: one.label,
                    why: short(&why),
                });
            }
        }
    }
    let times = match asked_times(input, scene)? {
        Some(times) => times,
        None => {
            let spans = made.iter().filter_map(|m| {
                let e = program_of(m, &scene.id, &layer.id)?;
                Some((e.start, e.start + e.duration))
            });
            let (from, to) = spans.fold((scene.duration, 0.0_f64), |(a, b), (from, to)| {
                (a.min(from), b.max(to))
            });
            let to = to.min(scene.duration);
            if from < to {
                moments(scene, layer, from, to)
            } else {
                moments(scene, layer, 0.0, scene.duration)
            }
        }
    };
    let without = current
        .as_ref()
        .filter(|_| made.iter().any(|m| m.changes))
        .map(|current| {
            let op = json!({
                "type": "delete_animation", "sceneId": scene.id, "layerId": layer.id,
                "animationId": current.id,
            });
            kino_ops::apply_operations(&doc, &[op], &kino_ops::OperationContext::default())
                .map(|applied| applied.document)
                .map_err(|e| AgentError::Internal(e.to_string()))
        })
        .transpose()?;
    let house = svc.house().others(&doc.id, Some(&doc.name));
    let job = Job {
        media: StageMedia::new(svc.media()),
        data_dir: svc.config().data_dir.clone(),
        project_id: project_id.to_string(),
        rev,
        now: Arc::clone(&doc),
        without,
        scene: scene.clone(),
        layer: layer.clone(),
        layer_name,
        times,
        made,
        dropped,
        past: program_prints::past(&house),
        asked_edge: input
            .get("width")
            .and_then(Value::as_f64)
            .map(|w| w.clamp(120.0, 480.0) as u32),
    };
    tokio::task::spawn_blocking(move || job.run())
        .await
        .map_err(|e| AgentError::Internal(format!("look worker failed: {e}")))?
}

/// Where new ideas start: another place for every project, layer and sheet, so asking again shows
/// others.
fn fresh_seed(project_id: &str, layer_id: &str, sheets: &[Sheet]) -> u64 {
    let last = sheets.last().map_or(0, |s| s.sheet);
    let digest = Sha256::digest(format!("{project_id} {layer_id} {last}"));
    u64::from(u16::from_be_bytes([digest[0], digest[1]])) * 100
}

/// A try of the newest sheet, or the program on the layer, for others to grow from.
fn parent(
    wanted: Option<&str>,
    sheets: &[Sheet],
    current: Option<&Current>,
    layer_name: &str,
) -> Result<Parent, String> {
    let on_layer = || {
        let effect = &current?.effect;
        Some(Parent {
            code: effect.code.clone()?,
            params: json!(effect.to),
            inputs: json!(effect.inputs),
            models: json!(effect.models),
        })
    };
    let Some(wanted) = wanted.map(str::to_ascii_uppercase) else {
        return on_layer().ok_or_else(|| format!("{layer_name} runs no program to grow from."));
    };
    let op = sheets
        .last()
        .and_then(|sheet| sheet.variants.iter().find(|v| v.variant == wanted))
        .map(|kept| &kept.op)
        .ok_or_else(|| {
            format!(
                "the newest variants sheet has no {wanted}; grow from one it shows, or \"now\"."
            )
        })?;
    // An add holds its fields itself; a change of the layer's program holds them in `properties`,
    // and only the ones that changed.
    let fields = op.get("properties").unwrap_or(op);
    let field = |key: &str| fields.get(key).filter(|v| !v.is_null()).cloned();
    let mut parent = match (field("code"), on_layer()) {
        (Some(Value::String(code)), _) => Parent {
            code,
            params: Value::Null,
            inputs: Value::Null,
            models: Value::Null,
        },
        (_, Some(on)) => on,
        _ => return Err(format!("{wanted} holds no code to grow from.")),
    };
    if let Some(params) = field("params").or_else(|| field("to")) {
        parent.params = params;
    }
    if let Some(inputs) = field("inputs") {
        parent.inputs = inputs;
    }
    if let Some(models) = field("models") {
        parent.models = models;
    }
    Ok(parent)
}

/// A range over a setting the current program lacks is said once, with the settings it has,
/// rather than once for every try.
fn check_ranges(entries: &[Entry], current: &Current) -> Result<(), AgentError> {
    let code = current.effect.code.as_deref().unwrap_or_default();
    let header = kino_program::check(code).map_err(|e| bad(e.to_string()))?;
    for (entry, _) in entries.iter().filter(|(e, _)| e.get("code").is_none()) {
        for name in entry["params"].as_object().into_iter().flat_map(Map::keys) {
            if header.params.iter().all(|p| p.name != *name) {
                let has: Vec<String> = header
                    .params
                    .iter()
                    .map(|p| match p.kind {
                        ParamKind::Number { min, max, .. } => format!("{} {min}..{max}", p.name),
                        ParamKind::Color { .. } => format!("{} color", p.name),
                    })
                    .collect();
                return Err(bad(format!(
                    "The program on the layer has no setting \"{name}\". It has: {}.",
                    if has.is_empty() {
                        "none (declare one with `//! param heat 0..4 = 2`)".to_string()
                    } else {
                        has.join(", ")
                    }
                )));
            }
        }
    }
    Ok(())
}

// ---- kept sheets and the pick ---------------------------------------------------------------

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct KeptTry {
    pub variant: String,
    pub label: String,
    /// The engine op that puts it on the layer.
    pub op: Value,
    /// A whole idea (`idea_sheet`): the edit ops that build it. Empty for a program.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ops: Vec<Value>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub(crate) struct Sheet {
    pub sheet: u64,
    pub rev: u64,
    pub scene: String,
    pub layer: String,
    pub variants: Vec<KeptTry>,
}

fn sheets_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("program-variants")
}

pub(crate) fn sheets_file(data_dir: &Path, project_id: &str) -> PathBuf {
    sheets_dir(data_dir).join(format!("{project_id}.json"))
}

pub(crate) fn read_sheets(file: &Path) -> Vec<Sheet> {
    std::fs::read(file)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
        .unwrap_or_default()
}

/// Saves a sheet as the project's newest, of at most `most`, and gives its number.
pub(crate) fn keep_sheet(
    data_dir: &Path,
    project_id: &str,
    mut sheet: Sheet,
    most: usize,
) -> Result<u64, AgentError> {
    static WRITING: Mutex<()> = Mutex::new(());
    let _writing = WRITING.lock().unwrap_or_else(PoisonError::into_inner);
    let file = sheets_file(data_dir, project_id);
    let mut sheets = read_sheets(&file);
    let number = sheets.last().map_or(1, |s| s.sheet + 1);
    sheet.sheet = number;
    sheets.push(sheet);
    let extra = sheets.len().saturating_sub(most);
    sheets.drain(..extra);
    std::fs::create_dir_all(sheets_dir(data_dir))?;
    let bytes = serde_json::to_vec(&sheets).map_err(|e| AgentError::Internal(e.to_string()))?;
    kino_store::atomic::write_atomic(&file, &bytes)?;
    prune(&sheets_dir(data_dir), &file);
    Ok(number)
}

/// Deletes the oldest projects' sheets over the limits; never `keep`.
fn prune(dir: &Path, keep: &Path) {
    let mut files: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let about = entry.metadata().ok()?;
            Some((about.modified().ok()?, about.len(), entry.path()))
        })
        .collect();
    files.sort_by_key(|(when, ..)| std::cmp::Reverse(*when));
    let mut bytes = 0;
    for (n, (_, size, path)) in files.iter().enumerate() {
        bytes += size;
        if (n >= FILES_MOST || bytes > BYTES_MOST) && path != keep {
            let _ = std::fs::remove_file(path);
        }
    }
}

/// `pick_variant {variant:"V3", sheet?}` as the op that was tried. `None` when `op` names no
/// program variant (it then picks a scene variant).
pub(crate) fn picked(
    data_dir: &Path,
    project_id: &str,
    doc: &Document,
    op: &Value,
) -> Option<Result<DocExpansion, String>> {
    let wanted = match op.get("variant")? {
        Value::Null => return None,
        Value::String(code) => code.trim().to_ascii_uppercase(),
        other => format!("V{other}"),
    };
    let find = || {
        let sheets = read_sheets(&sheets_file(data_dir, project_id));
        let numbers: Vec<String> = sheets.iter().map(|s| s.sheet.to_string()).collect();
        let sheet = match op.get("sheet").and_then(Value::as_u64) {
            Some(n) => sheets.iter().find(|s| s.sheet == n).ok_or_else(|| {
                format!("No variants sheet {n} is kept. Kept: {}.", numbers.join(", "))
            })?,
            None => sheets.last().ok_or(
                "No programs were tried in this project yet: look {mode:\"variants\", layer, programs:[...]} first.",
            )?,
        };
        let kept = sheet
            .variants
            .iter()
            .find(|v| v.variant == wanted)
            .ok_or_else(|| {
                format!(
                    "Variants sheet {} has no \"{wanted}\". It has V1 to V{}.",
                    sheet.sheet,
                    sheet.variants.len()
                )
            })?;
        let layer = doc
            .scenes
            .iter()
            .filter(|s| s.id == sheet.scene)
            .flat_map(|s| &s.layers)
            .find(|l| l.id == sheet.layer)
            .ok_or("The layer those programs were tried on is no longer in the scene.")?;
        Ok(DocExpansion {
            operations: vec![kept.op.clone()],
            notes: vec![format!(
                "pick_variant: {wanted} ({}) of sheet {} is on {}",
                kept.label, sheet.sheet, layer.name
            )],
        })
    };
    Some(find())
}

#[cfg(test)]
#[path = "explore_tests.rs"]
mod tests;
