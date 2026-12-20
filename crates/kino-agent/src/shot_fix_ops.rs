//! Footage fixes (`backend/agent/lift-dark.mjs`, `upscale-blocks.mjs`, `exposure-match.mjs`, with
//! the math of `engine/quality/liftDark.js` and `upscaleBlocks.js`). `lift_dark` brightens a dark
//! shot with a curve read from its own tones, `deblock_upscaled` smooths the codec blocks a
//! punch-in blows up, and `match_references` grades each shot toward the brightness of the
//! project's saved references.
//! The frames come from the native renderer; what is added is ordinary effects (curves, grain,
//! deblock), so preview, look and render draw them the same way.

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_anim::{create_effect_animation, effects};
use kino_quality::check_view::{
    CheckView, CheckViewOptions, ViewItem, area, box_at, create_check_view, intersection,
};
use kino_quality::techniques::covered_at;
use kino_quality::types::Rect;
use kino_render_gpu::lut::build_curves_lut_256;
use kino_render_gpu::{ExternalLayerSource, GpuCompositor, RenderFrameOptions};
use kino_schema::{Animation, Document, Layer, LayerType, Scene};
use kino_store::parse_media_source;
use kino_text::FontRegistry;
use serde_json::{Value, json};

use crate::reach_ops::Reached;
use crate::stage_media::StageMedia;

const LIFT_HELP: &str = "lift_dark {layer | layers, target?, grain?, reduced?, remove?}: brightens dark shots with a curve read from each shot's own tones: the black point stays, the mids rise to target (mean luma 0 to 255; left out, the median of the scene's other shots), the highlights roll off; from a 1 stop lift a small grain matched to the curve breaks up compression blocks (grain:false leaves it off, a number sets its amount; one grain per source pixel; still under reduced motion or reduced:true). A video whose codec block grid measures 1.5 times the steps inside the blocks gets a deblock <layer>.lift-deblock before the curve; the receipt gives the block step before and after. Effects <layer>.lift (curves) and <layer>.lift-grain; again replaces them; remove:true takes them off. The receipt: mean and contrast (p90-p10) before and after, beside a plain gamma to the same mean.";
const DEBLOCK_HELP: &str = "deblock_upscaled {layer? | layers?, ratio?, scene?, remove?}: for video and picture layers drawn over ratio times their file (default 1.3, soft_upscale's line; left out: every such layer in the scene) it measures the source's codec block step on the source grid at the largest scale, on 3 full-size frames of the layer drawn alone with its grain left off, and where the steps on the grid lines are 1.5 times or more those inside the blocks adds an ordinary deblock <layer>.upscale-deblock over the stretch drawn over the ratio, first in the layer's effects so it runs before a curve or grain. Nothing is added to a layer under the ratio or one without blocks. The receipt per layer: the scale, the file pixels across the frame, the block step before and after. Again replaces them; remove:true takes them off.";
const MATCH_HELP: &str = "match_references {scene?, layer? | layers?, remove?, lower?}: it brings each shot's mean brightness inside your saved references' range (2 or more measured; a reference saved from a video file on this Mac is measured on its frame strips): a dark shot to the lower third of it (never above their median); a shot brighter than every reference is brought down only with lower:true; contrast only when a shot is flatter than every reference, never past its highlights. Exposure only, never a reference's color. Each grade is a color-grade <layer>.match-ref (stops with a soft shoulder); shots inside the range are left alone; sending it again replaces its grades; remove:true takes them off.";

/// The help line of a footage fix, or None for another op.
pub fn help(op_type: &str) -> Option<&'static str> {
    Some(match op_type {
        "lift_dark" => LIFT_HELP,
        "deblock_upscaled" => DEBLOCK_HELP,
        "match_references" => MATCH_HELP,
        _ => return None,
    })
}

pub async fn apply(
    svc: &crate::AgentService,
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<Reached, String> {
    let bundled;
    let fonts = match fonts {
        Some(f) => f,
        None => {
            bundled = FontRegistry::with_bundled();
            &bundled
        }
    };
    match op.get("type").and_then(Value::as_str).unwrap_or("") {
        "lift_dark" => on_big_stack(|| lift_dark(svc, doc, op, fonts)),
        "deblock_upscaled" => on_big_stack(|| deblock_upscaled(svc, doc, op, fonts)),
        "match_references" if flag(op, "remove", "match_references")? => match_remove(doc, op),
        "match_references" => {
            let state = svc
                .agent_state()
                .read(&doc.id)
                .await
                .map_err(|e| e.to_string())?;
            if op
                .get("to")
                .or_else(|| op.get("toId"))
                .and_then(Value::as_str)
                .is_some_and(crate::color_match::is_dna_target)
            {
                return crate::color_match::apply_with_state(svc, doc, op, Some(&state), None);
            }
            let saved = crate::references::saved_refs(&state).saved;
            on_big_stack(|| match_references(svc, doc, op, fonts, &saved))
        }
        other => Err(format!("Unknown operation {other}.")),
    }
}

// ---------------------------------------------------------------- shared

/// Runs `work` on its own thread with a 16 MiB stack and waits for it. Building the renderer's
/// pipelines validates its shaders recursively, which can pass a 2 MiB worker stack when the op
/// is reached deep in a call (compose {from:"board"} lifting its shots).
pub(crate) fn on_big_stack<T: Send>(work: impl FnOnce() -> T + Send) -> T {
    std::thread::scope(|scope| {
        let handle = std::thread::Builder::new()
            .name("kino-shot-fix".into())
            .stack_size(16 << 20)
            .spawn_scoped(scope, work)
            .expect("start the shot-fix thread");
        match handle.join() {
            Ok(value) => value,
            Err(panic) => std::panic::resume_unwind(panic),
        }
    })
}

#[derive(Clone)]
struct Frame {
    width: usize,
    height: usize,
    pixels: Vec<u8>,
}

/// Draws frames of a document with the native renderer and the project's media.
struct Drawer {
    media: StageMedia,
    compositor: GpuCompositor,
}

impl Drawer {
    fn new(svc: &crate::AgentService, doc: &Document, op: &str) -> Result<Self, String> {
        let media = StageMedia::new(svc.media());
        let compositor = media.compositor(doc).map_err(|e| {
            format!("{op} measures rendered frames, and kino's renderer could not start here ({e}). Nothing was changed.")
        })?;
        Ok(Self { media, compositor })
    }

    /// Frames at `times`, `width` pixels wide; `solo` draws only that layer and its groups, its
    /// finish grain left off.
    fn draw(
        &mut self,
        doc: &Document,
        scene: &Scene,
        times: &[f64],
        width: f64,
        solo: Option<&str>,
    ) -> Vec<Option<Frame>> {
        let w = width.round().max(1.0) as u32;
        let h = (width * scene.height / scene.width.max(1.0))
            .round()
            .max(1.0) as u32;
        let opts = RenderFrameOptions {
            width: Some(w),
            height: Some(h),
            design: false,
            include_finish: true,
            no_grain: solo.is_some(),
            solo: solo.map(|id| vec![id.to_string()]),
            ..RenderFrameOptions::default()
        };
        let media: &dyn ExternalLayerSource = &self.media;
        times
            .iter()
            .map(|&time| {
                self.compositor
                    .render_frame_rgba(doc, &scene.id, time, &opts, Some(media))
                    .ok()
                    .filter(|pixels| pixels.len() == (w * h * 4) as usize)
                    .map(|pixels| Frame {
                        width: w as usize,
                        height: h as usize,
                        pixels,
                    })
            })
            .collect()
    }
}

fn hundredth(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn plural(count: usize) -> &'static str {
    if count == 1 { "" } else { "s" }
}

fn scene_index(doc: &Document, op: &Value) -> Result<usize, String> {
    match op.get("sceneId").and_then(Value::as_str) {
        Some(id) => doc
            .scenes
            .iter()
            .position(|s| s.id == id)
            .ok_or_else(|| format!("No scene \"{id}\".")),
        None if !doc.scenes.is_empty() => Ok(0),
        None => Err("The project has no scene.".into()),
    }
}

fn layer_ids(op: &Value) -> Vec<String> {
    let mut ids: Vec<String> = op
        .get("layerIds")
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_default();
    if let Some(id) = op.get("layerId").and_then(Value::as_str)
        && !ids.iter().any(|i| i == id)
    {
        ids.insert(0, id.to_string());
    }
    ids
}

fn flag(op: &Value, field: &str, name: &str) -> Result<bool, String> {
    match op.get(field) {
        None | Some(Value::Null) => Ok(false),
        Some(Value::Bool(on)) => Ok(*on),
        Some(_) => Err(format!("{name} {field} is true or false.")),
    }
}

fn layer_name(scene: &Scene, id: &str) -> String {
    scene
        .layers
        .iter()
        .find(|l| l.id == id)
        .map(|l| l.name.clone())
        .filter(|n| !n.is_empty())
        .unwrap_or_else(|| id.to_string())
}

/// The document with the animations `gone` picks (layer id, animation id) taken off in one scene,
/// and how many went.
fn take_off(doc: &Document, scene: usize, gone: impl Fn(&str, &str) -> bool) -> (Document, usize) {
    let mut next = doc.clone();
    let mut count = 0;
    for layer in &mut next.scenes[scene].layers {
        let before = layer.animations.len();
        let id = layer.id.clone();
        layer.animations.retain(|a| !gone(&id, a.id()));
        count += before - layer.animations.len();
    }
    (next, count)
}

/// The document with the grain effects on one layer left off (a grain hides the blocks).
fn without_grain(doc: &Document, scene: usize, layer_id: &str) -> Document {
    let mut next = doc.clone();
    if let Some(layer) = next.scenes[scene]
        .layers
        .iter_mut()
        .find(|l| l.id == layer_id)
    {
        layer
            .animations
            .retain(|a| !matches!(a, Animation::Effect(e) if e.effect == "grain"));
    }
    next
}

fn effect(
    layer: &Layer,
    key: &str,
    id: String,
    parameters: Value,
    scene_duration: f64,
) -> Result<Animation, String> {
    let params: BTreeMap<String, Value> = parameters
        .as_object()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();
    create_effect_animation(key, layer, 0.0, scene_duration, id, &params)
        .map(Animation::Effect)
        .map_err(|e| format!("The {key} effect could not be made: {e}"))
}

/// The file's pixel size of a video or picture layer, from its media record.
fn media_size(svc: &crate::AgentService, layer: &Layer) -> Option<(f64, f64)> {
    let parsed = parse_media_source(&layer.src)?;
    let record = svc.media().read_record(&parsed.id).ok().flatten()?;
    let number = |key: &str| record.extra.get(key).and_then(Value::as_f64);
    match (number("width"), number("height")) {
        (Some(w), Some(h)) if w > 0.0 && h > 0.0 => Some((w, h)),
        _ => None,
    }
}

fn is_picture(item: &ViewItem) -> bool {
    matches!(item.kind.as_str(), "video" | "image")
}

fn own_item(item: &ViewItem) -> bool {
    is_picture(item)
        && !item.is_mask
        && !item.source.layer_id.is_empty()
        && item.source.component_path.is_none()
}

/// `count` indices spread over a list of `len` (`upscaleBlocks.js spread`).
fn spread(len: usize, count: usize) -> Vec<usize> {
    let k = count.min(len);
    let mut out: Vec<usize> = Vec::new();
    for step in 0..k {
        let index = (((step as f64 + 0.5) / k as f64) * len as f64).floor() as usize;
        if !out.contains(&index) {
            out.push(index);
        }
    }
    out
}

fn median(values: &[f64]) -> Option<f64> {
    let mut sorted: Vec<f64> = values.iter().copied().filter(|v| v.is_finite()).collect();
    sorted.sort_by(f64::total_cmp);
    sorted.get(sorted.len() / 2).copied()
}

// ---------------------------------------------------------------- tones (liftDark.js)

const MAX_STOPS: f64 = 4.0;
const CURVE_STEPS: usize = 13;
const GRAIN_FROM_STOPS: f64 = 1.0;
const GRAIN_MIN: f64 = 0.04;
const GRAIN_MAX: f64 = 0.25;
const GRAIN_SPREAD: f64 = 0.144;
const VIDEO_BLACK: f64 = 16.0 / 255.0;

fn luma(pixels: &[u8], at: usize, table: Option<&[u8; 256]>) -> f64 {
    let level = |v: u8| match table {
        Some(t) => t[v as usize] as f64,
        None => v as f64,
    };
    0.2126 * level(pixels[at]) + 0.7152 * level(pixels[at + 1]) + 0.0722 * level(pixels[at + 2])
}

#[derive(Clone, Copy)]
struct Stats {
    mean: f64,
    p2: f64,
    p10: f64,
    p50: f64,
    contrast: f64,
}

/// Rec. 709 luma statistics of frames, 0 to 1, each channel drawn through `table` first.
fn luma_stats(frames: &[Frame], table: Option<&[u8; 256]>) -> Option<Stats> {
    let mut histogram = [0f64; 256];
    let (mut total, mut sum) = (0f64, 0f64);
    for frame in frames {
        for at in (0..frame.pixels.len().saturating_sub(3)).step_by(4) {
            let value = luma(&frame.pixels, at, table);
            histogram[(value.round() as usize).min(255)] += 1.0;
            sum += value;
            total += 1.0;
        }
    }
    if total == 0.0 {
        return None;
    }
    let at = |share: f64| {
        let mut seen = 0.0;
        for (value, count) in histogram.iter().enumerate() {
            seen += count;
            if seen >= share * total {
                return value as f64 / 255.0;
            }
        }
        1.0
    };
    let (p2, p10, p50, p90) = (at(0.02), at(0.1), at(0.5), at(0.9));
    Some(Stats {
        mean: sum / total / 255.0,
        p2,
        p10,
        p50,
        contrast: p90 - p10,
    })
}

fn to_linear(v: f64) -> f64 {
    if v <= 0.04045 {
        v / 12.92
    } else {
        ((v + 0.055) / 1.055).powf(2.4)
    }
}

fn to_srgb(v: f64) -> f64 {
    if v <= 0.0031308 {
        v * 12.92
    } else {
        1.055 * v.powf(1.0 / 2.4) - 0.055
    }
}

fn roll_off(value: f64, shoulder: f64) -> f64 {
    if shoulder <= 0.0 {
        return value.min(1.0);
    }
    let knee = 1.0 - 0.75 * shoulder;
    if value <= knee {
        return value;
    }
    let over = (value - knee) / (1.0 - knee);
    knee + (1.0 - knee) * (over / (1.0 + over))
}

fn smoothstep(value: f64) -> f64 {
    let t = value.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}

fn black_point(s: &Stats) -> f64 {
    let black = s.p2.clamp(0.0, 0.25);
    if s.p10 - black < 1.0 / 255.0 {
        black.min(VIDEO_BLACK)
    } else {
        black
    }
}

fn lift_value(x: f64, s: &Stats, stops: f64) -> f64 {
    let black = black_point(s);
    if x <= black {
        return x;
    }
    let u = (x - black) / (1.0 - black);
    let exposed = |v: f64| to_srgb(roll_off(2f64.powf(stops) * to_linear(v), 1.0));
    let lifted = black + (1.0 - black) * exposed(u) / exposed(1.0);
    let toe = s.p10.max(black + (s.p50 - black) / 2.0).max(black + 0.03);
    let weight = smoothstep(((x - black) / (toe - black)).min(1.0));
    x + weight * (lifted - x)
}

fn round4(v: f64) -> f64 {
    (v * 10_000.0).round() / 10_000.0
}

fn lift_curve(s: &Stats, stops: f64) -> Vec<[f64; 2]> {
    let black = black_point(s);
    let mut points = vec![[0.0, 0.0]];
    if black > 0.002 {
        points.push([round4(black), round4(black)]);
    }
    for step in 1..=CURVE_STEPS {
        let x = black + (1.0 - black) * (step as f64 / CURVE_STEPS as f64).powf(1.6);
        points.push([round4(x), round4(lift_value(x, s, stops))]);
    }
    points
}

/// The curves effect's table for master points, as the renderer builds it.
fn curve_table(points: &[[f64; 2]]) -> [u8; 256] {
    let lut = build_curves_lut_256(points, &[], &[], &[], 1.0);
    std::array::from_fn(|i| lut[i * 4])
}

fn gamma_table(gamma: f64) -> [u8; 256] {
    std::array::from_fn(|i| ((i as f64 / 255.0).powf(1.0 / gamma) * 255.0).round() as u8)
}

/// The value (to 0.01) in [low, high] that brings `mean(value)` nearest `target`.
fn solve(mean: impl Fn(f64) -> f64, target: f64, mut low: f64, mut high: f64) -> f64 {
    for _ in 0..16 {
        let middle = (low + high) / 2.0;
        if mean(middle) < target {
            low = middle;
        } else {
            high = middle;
        }
    }
    hundredth((low + high) / 2.0)
}

fn curved_mean(frames: &[Frame], s: &Stats, stops: f64) -> Option<f64> {
    luma_stats(frames, Some(&curve_table(&lift_curve(s, stops)))).map(|x| x.mean)
}

fn gamma_to_mean(frames: &[Frame], target: f64) -> (f64, Option<Stats>) {
    let gamma = solve(
        |g| {
            luma_stats(frames, Some(&gamma_table(g)))
                .map(|x| x.mean)
                .unwrap_or(0.0)
        },
        target,
        1.0,
        6.0,
    );
    (gamma, luma_stats(frames, Some(&gamma_table(gamma))))
}

struct Lift {
    before: Stats,
    after: Stats,
    stops: f64,
    curve: Vec<[f64; 2]>,
    grain: Option<(f64, f64)>,
}

fn lift_grain(s: &Stats, stops: f64, source_scale: f64) -> Option<(f64, f64)> {
    if stops < GRAIN_FROM_STOPS {
        return None;
    }
    let middle = s.p50.max(s.p2 + 0.02).min(0.98);
    let output = lift_value(middle, s, stops);
    let slope = (lift_value(middle + 1.0 / 255.0, s, stops) - output) * 255.0;
    let amount = (slope / 255.0) / (2.0 * GRAIN_SPREAD * output.max(0.05));
    Some((
        hundredth(amount.clamp(GRAIN_MIN, GRAIN_MAX)),
        (source_scale.clamp(1.0, 4.0) * 10.0).round() / 10.0,
    ))
}

fn lift_shot(frames: &[Frame], target: f64, source_scale: f64) -> Option<Lift> {
    let before = luma_stats(frames, None)?;
    if !target.is_finite() || target <= before.mean + 1.0 / 255.0 {
        return None;
    }
    let stops = solve(
        |v| curved_mean(frames, &before, v).unwrap_or(0.0),
        target,
        0.0,
        MAX_STOPS,
    );
    if stops <= 0.0 {
        return None;
    }
    let curve = lift_curve(&before, stops);
    let after = luma_stats(frames, Some(&curve_table(&curve)))?;
    if after.mean - before.mean < 1.0 / 255.0 {
        return None;
    }
    Some(Lift {
        before,
        after,
        stops,
        curve,
        grain: lift_grain(&before, stops, source_scale),
    })
}

fn slope_at(s: &Stats, stops: f64) -> f64 {
    let middle = s.p50.max(s.p2 + 0.02).min(0.98);
    lift_value(middle + 1.0 / 255.0, s, stops) - lift_value(middle, s, stops)
}

/// The largest lift whose block step stays at or under `bar`, for a step that measured `step` at
/// `stops` (the step grows with the curve's slope at the shot's median).
fn largest_lift(s: &Stats, stops: f64, step: f64, bar: f64) -> Option<f64> {
    let now = slope_at(s, stops);
    if step <= bar || now <= 0.0 {
        return None;
    }
    let drawn = |value: f64| step * slope_at(s, value) / now;
    if drawn(0.0) > bar {
        return Some(0.0);
    }
    let (mut low, mut high) = (0.0, stops);
    for _ in 0..16 {
        let middle = (low + high) / 2.0;
        if drawn(middle) <= bar {
            low = middle;
        } else {
            high = middle;
        }
    }
    Some((low * 100.0).floor() / 100.0)
}

/// Distinct luma levels the darker half of each frame holds (the half read on `reference`).
fn shadow_levels(frames: &[Frame], reference: &[Frame]) -> Option<usize> {
    let mut counts: HashMap<i64, usize> = HashMap::new();
    let mut total = 0usize;
    for (index, frame) in frames.iter().enumerate() {
        let Some(own) = reference.get(index) else {
            continue;
        };
        if own.pixels.len() != frame.pixels.len() || frame.pixels.is_empty() {
            continue;
        }
        let values: Vec<f64> = (0..own.pixels.len() / 4)
            .map(|p| luma(&own.pixels, p * 4, None))
            .collect();
        let mut sorted = values.clone();
        sorted.sort_by(f64::total_cmp);
        let cut = sorted[sorted.len() / 2];
        for (pixel, value) in values.iter().enumerate() {
            if *value > cut {
                continue;
            }
            *counts
                .entry(luma(&frame.pixels, pixel * 4, None).round() as i64)
                .or_default() += 1;
            total += 1;
        }
    }
    (total > 0).then(|| {
        counts
            .values()
            .filter(|c| **c as f64 >= total as f64 / 2000.0)
            .count()
    })
}

/// The pixels of a frame wholly inside `area` (scene pixels, `scale` frame pixels per scene pixel).
fn crop_frame(frame: &Frame, area: Option<Rect>, scale: f64) -> Frame {
    let Some(b) = area else {
        return frame.clone();
    };
    let x0 = ((b.x0 * scale - 1e-6).ceil().max(0.0)) as usize;
    let y0 = ((b.y0 * scale - 1e-6).ceil().max(0.0)) as usize;
    let x1 = ((b.x1 * scale + 1e-6).floor().max(0.0) as usize).min(frame.width);
    let y1 = ((b.y1 * scale + 1e-6).floor().max(0.0) as usize).min(frame.height);
    if x1 <= x0 || y1 <= y0 || (x0 == 0 && y0 == 0 && x1 == frame.width && y1 == frame.height) {
        return frame.clone();
    }
    let width = x1 - x0;
    let mut pixels = Vec::with_capacity(width * (y1 - y0) * 4);
    for y in y0..y1 {
        pixels.extend_from_slice(
            &frame.pixels[(y * frame.width + x0) * 4..(y * frame.width + x1) * 4],
        );
    }
    Frame {
        width,
        height: y1 - y0,
        pixels,
    }
}

// ---------------------------------------------------------------- codec blocks

const BLOCK_SIDES: [f64; 2] = [8.0, 16.0];
const ON_LINE: f64 = 0.5;
const OFF_LINE: f64 = 1.5;
const BLOCKY_RATIO: f64 = 1.5;
const BLOCKY_STEP: f64 = 0.1;
const DEBLOCK_TRIES: usize = 2;
const THRESHOLD_LIMIT: f64 = 12.0 / 255.0;

/// Where a file's pixels sit on the scene: top left and frame pixels per file pixel, and the part
/// of the frame to read.
#[derive(Clone, Copy)]
struct Grid {
    x0: f64,
    y0: f64,
    pitch: f64,
    area: Rect,
}

#[derive(Clone, Copy)]
struct Blocks {
    side: f64,
    edge: f64,
    step: f64,
    ratio: f64,
}

#[derive(Clone, Copy, PartialEq)]
struct Deblock {
    radius: f64,
    threshold: f64,
}

/// A file of `size` drawn in `b`: whole and centered (a clip, `cover` false) or covering it with
/// its edges cut (a picture, `cover` true), as the native renderer fits them.
fn source_grid(b: Rect, size: (f64, f64), cover: bool) -> Option<Grid> {
    let (bw, bh) = (b.x1 - b.x0, b.y1 - b.y0);
    if !(bw > 0.0 && bh > 0.0 && size.0 > 0.0 && size.1 > 0.0) {
        return None;
    }
    let pitch = if cover {
        (bw / size.0).max(bh / size.1)
    } else {
        (bw / size.0).min(bh / size.1)
    };
    let x0 = b.x0 + (bw - size.0 * pitch) / 2.0;
    let y0 = b.y0 + (bh - size.1 * pitch) / 2.0;
    let picture = Rect::new(x0, y0, x0 + size.0 * pitch, y0 + size.1 * pitch);
    Some(Grid {
        x0,
        y0,
        pitch,
        area: intersection(b, picture),
    })
}

/// The level steps on a codec's block grid against those inside the blocks.
fn block_step(frames: &[(&Frame, Grid)], side: f64) -> Option<Blocks> {
    let (mut edge, mut edge_count, mut inside, mut inside_count) = (0.0, 0usize, 0.0, 0usize);
    let distance = |at: f64, origin: f64, pitch: f64| {
        let blocks = (at - origin) / (pitch * side);
        (blocks - blocks.round()).abs() * pitch * side
    };
    for (frame, grid) in frames {
        let (width, height) = (frame.width as i64, frame.height as i64);
        let left = (grid.area.x0.ceil() as i64).max(0);
        let top = (grid.area.y0.ceil() as i64).max(0);
        let right = (grid.area.x1.floor() as i64).min(width);
        let bottom = (grid.area.y1.floor() as i64).min(height);
        let at = |x: i64, y: i64| luma(&frame.pixels, ((y * width + x) * 4) as usize, None);
        let mut add = |step: f64, near: f64| {
            if near < ON_LINE {
                edge += step;
                edge_count += 1;
            } else if near >= OFF_LINE {
                inside += step;
                inside_count += 1;
            }
        };
        for x in (left + 1)..right {
            let near = distance(x as f64, grid.x0, grid.pitch);
            if (ON_LINE..OFF_LINE).contains(&near) {
                continue;
            }
            for y in top..bottom {
                add((at(x, y) - at(x - 1, y)).abs(), near);
            }
        }
        for y in (top + 1)..bottom {
            let near = distance(y as f64, grid.y0, grid.pitch);
            if (ON_LINE..OFF_LINE).contains(&near) {
                continue;
            }
            for x in left..right {
                add((at(x, y) - at(x, y - 1)).abs(), near);
            }
        }
    }
    if edge_count == 0 || inside_count == 0 {
        return None;
    }
    let on_line = edge / edge_count as f64;
    let within = inside / inside_count as f64;
    let ratio = if within > 0.0 {
        on_line / within
    } else if on_line > 0.0 {
        f64::INFINITY
    } else {
        1.0
    };
    Some(Blocks {
        side,
        edge: on_line,
        step: on_line - within,
        ratio,
    })
}

/// The blockiest of the 8 and 16 pixel grids, or None when a block is under 4 frame pixels.
fn blockiness(frames: &[(&Frame, Grid)]) -> Option<Blocks> {
    let pitch = frames
        .iter()
        .map(|(_, g)| g.pitch)
        .fold(f64::INFINITY, f64::min);
    let mut best: Option<Blocks> = None;
    for side in BLOCK_SIDES.iter().filter(|s| *s * pitch >= 4.0) {
        if let Some(found) = block_step(frames, *side)
            && best.is_none_or(|b| found.ratio > b.ratio)
        {
            best = Some(found);
        }
    }
    best
}

fn deblock_for(measured: Option<Blocks>, source_scale: f64) -> Option<Deblock> {
    let m = measured?;
    if m.ratio < BLOCKY_RATIO || m.step < BLOCKY_STEP {
        return None;
    }
    Some(Deblock {
        radius: ((m.side / 4.0 * source_scale).clamp(0.5, 32.0) * 10.0).round() / 10.0,
        threshold: ((4.0 * m.edge).clamp(1.5, 6.0) / 255.0 * 1000.0).round() / 1000.0,
    })
}

fn stronger_deblock(base: Deblock, tries: usize, side: f64, source_scale: f64) -> Deblock {
    let t = tries as f64;
    Deblock {
        radius: ((32f64)
            .min(side / 2.0 * source_scale)
            .min(base.radius * (1.0 + 0.5 * t))
            * 10.0)
            .round()
            / 10.0,
        threshold: (THRESHOLD_LIMIT.min(base.threshold * (1.0 + 1.5 * t)) * 1000.0).round()
            / 1000.0,
    }
}

fn level(value: f64) -> f64 {
    hundredth(value)
}

/// The measured fact about a shot's blocks (`upscaleBlocks.js blockFact`).
fn block_fact(blocks: &Blocks, deblock: Option<Deblock>, after: Option<&Blocks>) -> String {
    let base = format!(
        "block step ({} px grid, levels on the grid lines over inside the blocks) {}{}",
        blocks.side,
        level(blocks.step),
        after
            .map(|a| format!(" to {}", level(a.step)))
            .unwrap_or_default()
    );
    match deblock {
        Some(d) => format!(
            "{base} (ratio {}, deblock radius {} threshold {})",
            level(blocks.ratio),
            d.radius,
            d.threshold
        ),
        None => format!(
            "{base} (ratio {}, under the 1.5x line: no deblock)",
            level(blocks.ratio)
        ),
    }
}

// ---------------------------------------------------------------- lift_dark

const MEASURE_WIDTH: f64 = 240.0;
const SECOND_PASS: f64 = 1.0;
const FALLBACK_TARGET: f64 = 100.0;
const PER_SHOT: usize = 6;
const BLOCK_FRAMES: usize = 3;
const OTHER_SHARE: f64 = 0.2;
const BRIGHT_SHOTS: usize = 3;
const BAR_FLOOR: f64 = 0.1;
const FALLBACK_BAR: f64 = 0.25;

#[derive(Clone, Copy, PartialEq)]
enum Grain {
    Auto,
    Off,
    Amount(f64),
}

#[derive(Clone)]
struct Shot {
    layer_id: String,
    times: Vec<f64>,
    boxes: Vec<Option<Rect>>,
    wholes: Vec<Rect>,
    video: bool,
    share: f64,
    first: f64,
    at: usize,
    frames: Vec<Frame>,
    grids: Option<Vec<Grid>>,
    grades: Vec<(String, String)>,
    bare: Option<Stats>,
}

/// The scene's pictures where each is shown whole and not hidden under a picture above it,
/// PER_SHOT times spread over those samples (`lift-dark.mjs pictureShots`).
fn picture_shots(view: &CheckView) -> Vec<Shot> {
    let frame = Rect::new(0.0, 0.0, view.width, view.height);
    let mut shots = Vec::new();
    for item in view.items.iter().filter(|i| own_item(i)) {
        let mut shown: Vec<(usize, Rect)> = Vec::new();
        for index in 0..view.times.len() {
            if (item.samples.opacity[index] as f64) < 0.9 || covered_at(view, item, index) {
                continue;
            }
            let b = intersection(view.visible_box_at(item, index), frame);
            if area(b) > 0.0 {
                shown.push((index, b));
            }
        }
        if shown.is_empty() {
            continue;
        }
        let mut picked: Vec<usize> = Vec::new();
        for step in 0..PER_SHOT {
            let at = ((((step as f64 + 0.5) / PER_SHOT as f64) * shown.len() as f64).floor()
                as usize)
                .min(shown.len() - 1);
            if !picked.contains(&at) {
                picked.push(at);
            }
        }
        let share = picked.iter().map(|&p| area(shown[p].1)).fold(0.0, f64::max) / area(frame);
        shots.push(Shot {
            layer_id: item.source.layer_id.clone(),
            times: picked.iter().map(|&p| view.times[shown[p].0]).collect(),
            boxes: picked.iter().map(|&p| Some(shown[p].1)).collect(),
            wholes: picked.iter().map(|&p| box_at(item, shown[p].0)).collect(),
            video: item.kind == "video",
            share,
            first: view.times[shown[0].0],
            at: 0,
            frames: Vec::new(),
            grids: None,
            grades: Vec::new(),
            bare: None,
        });
    }
    shots.sort_by(|a, b| a.first.total_cmp(&b.first));
    shots
}

/// PER_SHOT times over a layer's own time in the scene, measured on the whole frame.
fn own_shot(scene: &Scene, layer_id: &str) -> Option<Shot> {
    let layer = scene.layers.iter().find(|l| l.id == layer_id)?;
    let start = layer.media_start.max(0.0);
    let end = if layer.media_duration > 0.0 {
        (start + layer.media_duration).min(scene.duration)
    } else {
        scene.duration
    };
    if end <= start {
        return None;
    }
    Some(Shot {
        layer_id: layer_id.to_string(),
        times: (0..PER_SHOT)
            .map(|step| start + (end - start) * (step as f64 + 0.5) / PER_SHOT as f64)
            .collect(),
        boxes: vec![None; PER_SHOT],
        wholes: Vec::new(),
        video: false,
        share: 0.0,
        first: start,
        at: 0,
        frames: Vec::new(),
        grids: None,
        grades: Vec::new(),
        bare: None,
    })
}

/// The tone effects (the catalog's Color group and color-grade) on a layer and its groups, other
/// than the lift's own: (id, effect).
fn other_grades(scene: &Scene, layer_id: &str) -> Vec<(String, String)> {
    let tone: HashSet<&str> = effects()
        .iter()
        .filter(|e| e.group == "Color")
        .map(|e| e.key.as_str())
        .chain(["color-grade"])
        .collect();
    let own: HashSet<String> = lift_ids(layer_id).into_iter().collect();
    let mut found = Vec::new();
    let mut seen: HashSet<&str> = HashSet::new();
    let mut at = scene.layers.iter().find(|l| l.id == layer_id);
    while let Some(layer) = at {
        if !seen.insert(layer.id.as_str()) {
            break;
        }
        for animation in &layer.animations {
            if let Animation::Effect(e) = animation
                && e.enabled != Some(false)
                && tone.contains(e.effect.as_str())
                && !own.contains(&e.id)
            {
                found.push((e.id.clone(), e.effect.clone()));
            }
        }
        at = layer
            .parent_id
            .as_deref()
            .and_then(|p| scene.layers.iter().find(|l| l.id == p));
    }
    found
}

fn lift_ids(layer_id: &str) -> [String; 3] {
    [
        format!("{layer_id}.lift-deblock"),
        format!("{layer_id}.lift"),
        format!("{layer_id}.lift-grain"),
    ]
}

/// A small whole number from a layer id, so two lifted shots do not show the same grain.
fn seed_of(text: &str) -> u64 {
    text.chars()
        .fold(7u64, |sum, c| (sum * 31 + c as u64) % 100_000)
}

fn frames_of(shot: &Shot, frames: &[Option<Frame>], scale: f64) -> Vec<Frame> {
    (0..shot.times.len())
        .filter_map(|i| {
            frames
                .get(shot.at + i)?
                .as_ref()
                .map(|f| crop_frame(f, shot.boxes.get(i).copied().flatten(), scale))
        })
        .collect()
}

struct Entry {
    shot: usize,
    before: Stats,
    after: Stats,
    stops: f64,
    curve: Vec<[f64; 2]>,
    amount: Option<f64>,
    size: f64,
    gamma: (f64, Option<Stats>),
    blocks: Option<Blocks>,
    deblock: Option<Deblock>,
    first_landed: Option<f64>,
    blocks_after: Option<Blocks>,
    levels: Option<(Option<usize>, Option<usize>)>,
    tries: usize,
    first_deblock: Option<(Deblock, f64)>,
    largest: Option<(f64, f64)>,
}

/// What one fit sets on an entry, kept to put back when a second fit lands farther off.
#[derive(Clone)]
struct Fit {
    stops: f64,
    curve: Vec<[f64; 2]>,
    amount: Option<f64>,
    size: f64,
    gamma: (f64, Option<Stats>),
    after: Stats,
}

/// The lift's effects on `base`: a deblock (when the blocks call for it), the curve and the grain.
fn with_lift(
    base: &Document,
    si: usize,
    own: &[Shot],
    entries: &[Entry],
    still: bool,
) -> Result<Document, String> {
    let mut next = base.clone();
    let duration = next.scenes[si].duration;
    for entry in entries {
        let id = own[entry.shot].layer_id.clone();
        let layer = next.scenes[si]
            .layers
            .iter_mut()
            .find(|l| l.id == id)
            .ok_or_else(|| format!("No layer \"{id}\"."))?;
        let [deblock_id, curve_id, grain_id] = lift_ids(&id);
        let mut added = Vec::new();
        if let Some(d) = entry.deblock {
            let params = json!({ "radius": d.radius, "threshold": d.threshold });
            added.push(effect(layer, "deblock", deblock_id, params, duration)?);
        }
        let params = json!({ "master": entry.curve });
        added.push(effect(layer, "curves", curve_id, params, duration)?);
        if let Some(amount) = entry.amount {
            let mut params = json!({ "amount": amount, "size": entry.size, "seed": seed_of(&id) });
            if still {
                params["animated"] = json!(false);
            }
            added.push(effect(layer, "grain", grain_id, params, duration)?);
        }
        layer.animations.extend(added);
    }
    Ok(next)
}

type Measured = HashMap<String, (Option<Blocks>, Vec<Frame>)>;

/// Block steps of the shots in `sides` (layer id, the side to measure or None to find it), each
/// drawn alone at full size with its grain left off, on BLOCK_FRAMES of its sampled times.
fn blocks_all(
    drawer: &mut Drawer,
    doc: &Document,
    si: usize,
    shots: &[&Shot],
    sides: &[(String, Option<f64>)],
) -> Measured {
    let mut found = HashMap::new();
    for (layer_id, side) in sides {
        let Some(shot) = shots.iter().find(|s| &s.layer_id == layer_id) else {
            continue;
        };
        let Some(grids) = shot.grids.as_ref() else {
            continue;
        };
        let picks = spread(shot.times.len(), BLOCK_FRAMES);
        let times: Vec<f64> = picks.iter().map(|&i| shot.times[i]).collect();
        let drawn = without_grain(doc, si, layer_id);
        let scene = &drawn.scenes[si];
        let frames = drawer.draw(&drawn, scene, &times, scene.width, Some(layer_id));
        let pairs: Vec<(&Frame, Grid)> = frames
            .iter()
            .zip(picks.iter())
            .filter_map(|(f, &i)| f.as_ref().map(|f| (f, grids[i])))
            .collect();
        let blocks = match side {
            Some(s) => block_step(&pairs, *s),
            None => blockiness(&pairs),
        };
        let cropped = pairs
            .iter()
            .map(|(f, g)| crop_frame(f, Some(g.area), 1.0))
            .collect();
        found.insert(layer_id.clone(), (blocks, cropped));
    }
    found
}

/// Each entry's tones on the edit's render (overlays and the finish included).
#[allow(clippy::too_many_arguments)]
fn landed(
    drawer: &mut Drawer,
    doc: &Document,
    si: usize,
    times: &[f64],
    width: f64,
    scale: f64,
    own: &[Shot],
    entries: &[Entry],
) -> Vec<Option<Stats>> {
    let frames = drawer.draw(doc, &doc.scenes[si], times, width, None);
    entries
        .iter()
        .map(|e| luma_stats(&frames_of(&own[e.shot], &frames, scale), None))
        .collect()
}

fn levels255(value: f64) -> i64 {
    (value * 255.0).round() as i64
}

fn lift_dark(
    svc: &crate::AgentService,
    doc: &Document,
    op: &Value,
    fonts: &FontRegistry,
) -> Result<Reached, String> {
    let ids = layer_ids(op);
    if ids.is_empty() {
        return Err("lift_dark needs layer: the video or picture layer to lift.".into());
    }
    if ids.len() > 50 {
        return Err("lift_dark takes up to 50 layers.".into());
    }
    let target = match op.get("target") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_f64() {
            Some(t) if (1.0..=255.0).contains(&t) => Some(t),
            _ => return Err("lift_dark target is a mean luma from 1 to 255.".into()),
        },
    };
    let grain = match op.get("grain") {
        None | Some(Value::Null) | Some(Value::Bool(true)) => Grain::Auto,
        Some(Value::Bool(false)) => Grain::Off,
        Some(v) => match v.as_f64() {
            Some(n) if (0.0..=1.0).contains(&n) => Grain::Amount(n),
            _ => return Err("lift_dark grain is false or an amount from 0 to 1.".into()),
        },
    };
    let remove = flag(op, "remove", "lift_dark")?;
    let reduced = match op.get("reduced") {
        None | Some(Value::Null) => None,
        Some(Value::Bool(on)) => Some(*on),
        Some(_) => return Err("lift_dark reduced is true or false.".into()),
    };
    let si = scene_index(doc, op)?;
    let scene = &doc.scenes[si];
    for id in &ids {
        let layer = scene
            .layers
            .iter()
            .find(|l| &l.id == id)
            .ok_or_else(|| format!("{id} is not in scene {}.", scene.name))?;
        if !matches!(layer.layer_type, LayerType::Video | LayerType::Image) {
            return Err(format!(
                "lift_dark works on video and picture layers; {} is not one.",
                layer.name
            ));
        }
    }
    let name = |id: &str| layer_name(scene, id);
    let all_ids: HashSet<String> = ids.iter().flat_map(|id| lift_ids(id)).collect();
    let (base, old) = take_off(doc, si, |_, anim| all_ids.contains(anim));
    if remove {
        return Ok(Reached {
            document: base,
            notes: vec![format!(
                "lift_dark: took off {old} lift effect{}",
                plural(old)
            )],
        });
    }
    let base_scene = &base.scenes[si];
    let view = create_check_view(
        &base,
        &base_scene.id,
        &CheckViewOptions {
            fonts: Some(fonts),
            fps: None,
            reuse: true,
        },
    )
    .map_err(|e| format!("lift_dark could not read the scene: {e}"))?;
    let shots = picture_shots(&view);
    let mut own: Vec<Shot> = ids
        .iter()
        .filter_map(|id| {
            shots
                .iter()
                .find(|s| &s.layer_id == id)
                .cloned()
                .or_else(|| own_shot(base_scene, id))
        })
        .collect();
    let mut others: Vec<Shot> = shots
        .iter()
        .filter(|s| !ids.contains(&s.layer_id) && s.share >= OTHER_SHARE)
        .cloned()
        .collect();
    // A video's source pixels on the scene at each picked time; its frames are then cut to the
    // picture itself (the bars a contained clip leaves are neither its tones nor its blocks).
    for shot in own.iter_mut().chain(others.iter_mut()) {
        let layer = base_scene.layers.iter().find(|l| l.id == shot.layer_id);
        let size = match layer {
            Some(l) if shot.video && !shot.wholes.is_empty() => media_size(svc, l),
            _ => None,
        };
        let Some(size) = size else {
            continue;
        };
        let placed: Option<Vec<Grid>> = shot
            .wholes
            .iter()
            .enumerate()
            .map(|(i, whole)| {
                let mut grid = source_grid(*whole, size, false)?;
                if let Some(b) = shot.boxes.get(i).copied().flatten() {
                    grid.area = intersection(b, grid.area);
                }
                (area(grid.area) > 0.0).then_some(grid)
            })
            .collect();
        if let Some(placed) = placed.filter(|p| !p.is_empty()) {
            shot.boxes = placed.iter().map(|g| Some(g.area)).collect();
            shot.grids = Some(placed);
        }
    }
    let width = MEASURE_WIDTH.min(view.width);
    let scale = width / view.width.max(1.0);
    let mut times: Vec<f64> = Vec::new();
    for shot in own.iter_mut().chain(others.iter_mut()) {
        shot.at = times.len();
        times.extend(&shot.times);
    }
    let mut drawer = if times.is_empty() {
        None
    } else {
        Some(Drawer::new(svc, &base, "lift_dark")?)
    };
    if let Some(drawer) = drawer.as_mut() {
        let frames = drawer.draw(&base, base_scene, &times, width, None);
        for shot in own.iter_mut().chain(others.iter_mut()) {
            shot.frames = frames_of(shot, &frames, scale);
        }
        // Another grade already on a named shot: the shot's mean without those effects too.
        for shot in own.iter_mut() {
            shot.grades = other_grades(base_scene, &shot.layer_id);
        }
        let graded: Vec<usize> = (0..own.len())
            .filter(|&i| !own[i].grades.is_empty() && !own[i].frames.is_empty())
            .collect();
        if !graded.is_empty() {
            let drop: HashSet<String> = graded
                .iter()
                .flat_map(|&i| own[i].grades.iter().map(|g| g.0.clone()))
                .collect();
            let (bare, _) = take_off(&base, si, |_, anim| drop.contains(anim));
            let mut at = 0;
            let mut graded_times = Vec::new();
            for &i in &graded {
                graded_times.extend(&own[i].times);
            }
            let without = drawer.draw(&bare, &bare.scenes[si], &graded_times, width, None);
            for &i in &graded {
                let mut copy = own[i].clone();
                copy.at = at;
                own[i].bare = luma_stats(&frames_of(&copy, &without, scale), None);
                at += own[i].times.len();
            }
        }
    }
    let other_mean = median(
        &others
            .iter()
            .filter_map(|s| luma_stats(&s.frames, None).map(|x| x.mean))
            .collect::<Vec<_>>(),
    );
    let aim = match (target, other_mean) {
        (Some(t), _) => t / 255.0,
        (None, Some(m)) => m,
        (None, None) => FALLBACK_TARGET / 255.0,
    };
    let range = format!(
        "full range 0-255; video range 16-235: {}",
        (16.0 + aim * 219.0).round() as i64
    );
    let aim_line = match (target, other_mean) {
        (Some(t), _) => format!("target {t} ({range})"),
        (None, Some(m)) => format!(
            "target {} (median of {} other shot{}; {range})",
            levels255(m),
            others.len(),
            plural(others.len())
        ),
        (None, None) => format!(
            "target {FALLBACK_TARGET} (a starting guess, no other shot to follow; target:<0-255> sets it; {range})"
        ),
    };
    let pitch_of = |shot: &Shot| shot.grids.as_ref().map(|g| g[0].pitch).unwrap_or(1.0);
    let mut brights: Vec<(f64, &Shot)> = others
        .iter()
        .filter(|s| s.grids.is_some() && !s.frames.is_empty())
        .filter_map(|s| luma_stats(&s.frames, None).map(|x| (x.mean, s)))
        .filter(|(mean, _)| *mean >= aim)
        .collect();
    brights.sort_by(|a, b| b.0.total_cmp(&a.0));
    brights.truncate(BRIGHT_SHOTS);
    let measured_shots: Vec<&Shot> = own
        .iter()
        .filter(|s| s.grids.is_some())
        .chain(brights.iter().map(|(_, s)| *s))
        .collect();
    let mut measured_before: Measured = HashMap::new();
    if let Some(drawer) = drawer.as_mut() {
        let sides: Vec<(String, Option<f64>)> = measured_shots
            .iter()
            .map(|s| (s.layer_id.clone(), None))
            .collect();
        measured_before = blocks_all(drawer, &base, si, &measured_shots, &sides);
    }
    let block_before = |id: &str| measured_before.get(id).and_then(|m| m.0);
    let bright_steps: Vec<f64> = brights
        .iter()
        .filter_map(|(_, s)| block_before(&s.layer_id).map(|b| b.step))
        .filter(|v| v.is_finite())
        .collect();
    let (bar, bar_from) = match median(&bright_steps) {
        Some(m) => (
            m.max(BAR_FLOOR),
            format!(
                "median of {} bright shot{} ({})",
                bright_steps.len(),
                plural(bright_steps.len()),
                brights
                    .iter()
                    .map(|(_, s)| name(&s.layer_id))
                    .collect::<Vec<_>>()
                    .join(", ")
            ),
        ),
        None => (
            FALLBACK_BAR,
            "a starting guess: no bright shot measured".to_string(),
        ),
    };
    let composed_reduced = base_scene
        .composition
        .as_ref()
        .and_then(|c| c.get("reduced"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let still = reduced.unwrap_or(composed_reduced);
    let amount_of = |lift: &Lift| -> Option<f64> {
        match grain {
            Grain::Off => None,
            Grain::Amount(n) => Some(n),
            Grain::Auto => lift.grain.map(|g| g.0),
        }
        .filter(|a| *a > 0.0)
    };
    let mut entries: Vec<Entry> = Vec::new();
    let mut skipped: Vec<usize> = Vec::new();
    for (i, shot) in own.iter().enumerate() {
        let Some(lift) = lift_shot(&shot.frames, aim, pitch_of(shot)) else {
            skipped.push(i);
            continue;
        };
        let blocks = block_before(&shot.layer_id);
        entries.push(Entry {
            shot: i,
            amount: amount_of(&lift),
            size: lift.grain.map(|g| g.1).unwrap_or(1.0),
            gamma: gamma_to_mean(&shot.frames, lift.after.mean),
            blocks,
            deblock: deblock_for(blocks, pitch_of(shot)),
            before: lift.before,
            after: lift.after,
            stops: lift.stops,
            curve: lift.curve,
            first_landed: None,
            blocks_after: None,
            levels: None,
            tries: 0,
            first_deblock: None,
            largest: None,
        });
    }
    let mut after = base.clone();
    if let (Some(drawer), false) = (drawer.as_mut(), entries.is_empty()) {
        after = with_lift(&base, si, &own, &entries, still)?;
        let first = landed(drawer, &after, si, &times, width, scale, &own, &entries);
        for (entry, now) in entries.iter_mut().zip(first) {
            if let Some(now) = now {
                entry.after = now;
            }
        }
        // A shot more than SECOND_PASS levels off, and not held by the stop cap, is fitted once
        // more at the target plus its miss, and keeps that fit when it lands closer.
        let mut again: Vec<(usize, Fit)> = Vec::new();
        for (index, entry) in entries.iter_mut().enumerate() {
            let miss = aim - entry.after.mean;
            if miss.abs() * 255.0 <= SECOND_PASS || (miss > 0.0 && entry.stops >= MAX_STOPS) {
                continue;
            }
            let shot = &own[entry.shot];
            let Some(lift) = lift_shot(&shot.frames, aim + miss, pitch_of(shot)) else {
                continue;
            };
            let kept = Fit {
                stops: entry.stops,
                curve: entry.curve.clone(),
                amount: entry.amount,
                size: entry.size,
                gamma: entry.gamma,
                after: entry.after,
            };
            entry.amount = amount_of(&lift);
            entry.size = lift.grain.map(|g| g.1).unwrap_or(1.0);
            entry.gamma = gamma_to_mean(&shot.frames, lift.after.mean);
            entry.stops = lift.stops;
            entry.curve = lift.curve;
            again.push((index, kept));
        }
        if !again.is_empty() {
            let trial = with_lift(&base, si, &own, &entries, still)?;
            let second = landed(drawer, &trial, si, &times, width, scale, &own, &entries);
            for (index, kept) in again {
                let entry = &mut entries[index];
                match second[index] {
                    Some(now) if (aim - now.mean).abs() < (aim - kept.after.mean).abs() => {
                        entry.after = now;
                        entry.first_landed = Some(kept.after.mean);
                    }
                    _ => {
                        entry.stops = kept.stops;
                        entry.curve = kept.curve;
                        entry.amount = kept.amount;
                        entry.size = kept.size;
                        entry.gamma = kept.gamma;
                        entry.after = kept.after;
                    }
                }
            }
            after = with_lift(&base, si, &own, &entries, still)?;
        }
        let own_refs: Vec<&Shot> = own.iter().collect();
        let sides_of = |entries: &[&Entry]| -> Vec<(String, Option<f64>)> {
            entries
                .iter()
                .filter_map(|e| {
                    e.blocks
                        .map(|b| (own[e.shot].layer_id.clone(), Some(b.side)))
                })
                .collect()
        };
        let before_frames = |id: &str| -> Vec<Frame> {
            measured_before
                .get(id)
                .map(|m| m.1.clone())
                .unwrap_or_default()
        };
        let sides = sides_of(&entries.iter().collect::<Vec<_>>());
        let found = blocks_all(drawer, &after, si, &own_refs, &sides);
        for entry in entries.iter_mut() {
            let id = &own[entry.shot].layer_id;
            if let Some((Some(blocks), frames)) = found.get(id) {
                let reference = before_frames(id);
                entry.blocks_after = Some(*blocks);
                entry.levels = Some((
                    shadow_levels(&reference, &reference),
                    shadow_levels(frames, &reference),
                ));
            }
        }
        // A step after the lift over the bar gets a stronger deblock, up to DEBLOCK_TRIES, and
        // keeps the try that drew the smallest step.
        for tries in 1..=DEBLOCK_TRIES {
            let trying: Vec<usize> = (0..entries.len())
                .filter(|&i| {
                    let e = &entries[i];
                    e.deblock.is_some()
                        && e.blocks_after.is_some_and(|b| b.step > bar)
                        && e.tries < DEBLOCK_TRIES
                })
                .collect();
            if trying.is_empty() {
                break;
            }
            let mut kept = Vec::new();
            for &i in &trying {
                let pitch = pitch_of(&own[entries[i].shot]);
                let e = &mut entries[i];
                let (Some(deblock), Some(step_after), Some(blocks)) =
                    (e.deblock, e.blocks_after, e.blocks)
                else {
                    continue;
                };
                kept.push((i, deblock, step_after, e.levels));
                let first = *e.first_deblock.get_or_insert((deblock, step_after.step));
                e.tries = tries;
                e.deblock = Some(stronger_deblock(first.0, tries, blocks.side, pitch));
            }
            let trial = with_lift(&base, si, &own, &entries, still)?;
            let sides = sides_of(&trying.iter().map(|&i| &entries[i]).collect::<Vec<_>>());
            let found = blocks_all(drawer, &trial, si, &own_refs, &sides);
            for (i, deblock, step_after, levels) in kept {
                let id = own[entries[i].shot].layer_id.clone();
                let e = &mut entries[i];
                match found.get(&id) {
                    Some((Some(now), frames)) if now.step < step_after.step => {
                        let reference = before_frames(&id);
                        e.blocks_after = Some(*now);
                        e.levels = Some((
                            e.levels.and_then(|l| l.0),
                            shadow_levels(frames, &reference),
                        ));
                    }
                    _ => {
                        e.deblock = Some(deblock);
                        e.blocks_after = Some(step_after);
                        e.levels = levels;
                        e.tries = DEBLOCK_TRIES;
                    }
                }
            }
        }
        if entries.iter().any(|e| e.first_deblock.is_some()) {
            after = with_lift(&base, si, &own, &entries, still)?;
        }
        // Still over the bar: the largest lift that keeps the step under it; the lift asked for
        // is applied all the same.
        for entry in entries.iter_mut() {
            let Some(step) = entry.blocks_after.map(|b| b.step).filter(|s| *s > bar) else {
                continue;
            };
            let frames = &own[entry.shot].frames;
            let model = curved_mean(frames, &entry.before, entry.stops).unwrap_or(entry.after.mean);
            let miss = entry.after.mean - model;
            if let Some(stops) = largest_lift(&entry.before, entry.stops, step, bar)
                && let Some(mean) = curved_mean(frames, &entry.before, stops)
            {
                entry.largest = Some((stops, (mean + miss).clamp(0.0, 1.0)));
            }
        }
    }
    let shot_line = |e: &Entry| -> String {
        let shot = &own[e.shot];
        let span = match shot.times.as_slice() {
            [] => String::new(),
            [only] => format!(" at {} s", hundredth(*only)),
            [first, .., last] => format!(" over {} to {} s", hundredth(*first), hundredth(*last)),
        };
        let measured = format!(
            "measured on the edit's render at {width} px wide ({} frame{}{span})",
            shot.times.len(),
            plural(shot.times.len())
        );
        let grade_note = match shot.bare {
            Some(bare) if levels255(bare.mean) != levels255(e.before.mean) => format!(
                ", on top of {} already there: {} without {}, {} with",
                shot.grades
                    .iter()
                    .map(|(id, effect)| format!("{id} ({effect})"))
                    .collect::<Vec<_>>()
                    .join(", "),
                levels255(bare.mean),
                if shot.grades.len() == 1 { "it" } else { "them" },
                levels255(e.before.mean)
            ),
            _ => String::new(),
        };
        let (gamma, gamma_stats) = e.gamma;
        let gamma_stats = gamma_stats.unwrap_or(e.after);
        let block_line = match e.blocks {
            None => String::new(),
            Some(b) => {
                let mut line = format!(
                    ", block step ({} px grid, levels on the grid lines over inside the blocks, grain off) {} to {}{}",
                    b.side,
                    level(b.step),
                    e.blocks_after
                        .map(|a| level(a.step).to_string())
                        .unwrap_or_else(|| "?".into()),
                    match e.deblock {
                        Some(d) =>
                            format!(", deblock radius {} threshold {}", d.radius, d.threshold),
                        None => " (no deblock: under the 1.5x line)".into(),
                    }
                );
                if let (Some((first, step)), Some(d)) = (e.first_deblock, e.deblock) {
                    line.push_str(&format!(
                        " (fitted again: radius {} threshold {} drew {}; kept the try that drew least{})",
                        first.radius,
                        first.threshold,
                        level(step),
                        if d == first { ", the first" } else { "" }
                    ));
                }
                line.push_str(&format!(", bar {} ({bar_from})", level(bar)));
                if let Some((stops, mean)) = e.largest {
                    line.push_str(&format!(
                        ", still over it: the largest lift that keeps the step under is about +{stops} stops (mean about {}; an estimate from the curve's slope at the shot's median), the +{} asked is applied",
                        levels255(mean),
                        e.stops
                    ));
                }
                if let Some((Some(before), Some(after))) = e.levels {
                    line.push_str(&format!(
                        ", shadow levels (distinct, darker half) {before} to {after}"
                    ));
                }
                line
            }
        };
        format!(
            "{} mean {} to {} {measured}{grade_note}, contrast (p90-p10) {} to {}, black {} to {} (a plain gamma {gamma} to the same mean: contrast {}, black {}); +{} stops{}{}{block_line}",
            name(&shot.layer_id),
            levels255(e.before.mean),
            levels255(e.after.mean),
            levels255(e.before.contrast),
            levels255(e.after.contrast),
            levels255(e.before.p2),
            levels255(e.after.p2),
            levels255(gamma_stats.contrast),
            levels255(gamma_stats.p2),
            e.stops,
            e.first_landed
                .map(|m| format!(" (fitted twice: the first fit drew {})", levels255(m)))
                .unwrap_or_default(),
            e.amount
                .map(|a| format!(
                    ", grain {a} size {}{}",
                    e.size,
                    if still { " still" } else { "" }
                ))
                .unwrap_or_default(),
        )
    };
    let kept = if skipped.is_empty() {
        String::new()
    } else {
        let list = skipped
            .iter()
            .map(|&i| {
                let shot = &own[i];
                let mean = luma_stats(&shot.frames, None)
                    .map(|s| s.mean)
                    .unwrap_or(0.0);
                let graded = match shot.bare {
                    Some(bare) if levels255(bare.mean) != levels255(mean) => format!(
                        " ({} without {})",
                        levels255(bare.mean),
                        shot.grades
                            .iter()
                            .map(|g| g.0.clone())
                            .collect::<Vec<_>>()
                            .join(", ")
                    ),
                    _ => String::new(),
                };
                format!("{} {}{graded}", name(&shot.layer_id), levels255(mean))
            })
            .collect::<Vec<_>>()
            .join(", ");
        format!("; {list} already at or above it, left alone")
    };
    let line = if entries.is_empty() {
        let tail = if kept.is_empty() {
            format!(
                " (no frame of {} measured)",
                ids.iter().map(|id| name(id)).collect::<Vec<_>>().join(", ")
            )
        } else {
            kept
        };
        format!("lift_dark {aim_line}: nothing lifted{tail}.")
    } else {
        format!(
            "lift_dark {aim_line}: {}{kept}. Effects {}<layer>.lift (curves) and <layer>.lift-grain; again replaces them, remove:true takes them off.",
            entries.iter().map(shot_line).collect::<Vec<_>>().join("; "),
            if entries.iter().any(|e| e.deblock.is_some()) {
                "<layer>.lift-deblock (deblock), "
            } else {
                ""
            }
        )
    };
    Ok(Reached {
        document: after,
        notes: vec![line],
    })
}

// ---------------------------------------------------------------- deblock_upscaled

const UPSCALE_MAX: f64 = 1.3;
const AT_PEAK: f64 = 0.97;
const SHOWN: f32 = 0.3;
const SOFT_BLUR: f64 = 16.0;
const FAST_ZOOM: f64 = 0.6;
const UPSCALE_SUFFIX: &str = ".upscale-deblock";

struct Sample {
    index: usize,
    time: f64,
    magnified: f64,
    area: Rect,
}

fn zooming_fast(view: &CheckView, item: &ViewItem, index: usize) -> bool {
    let before = index.saturating_sub(1);
    let after = (index + 1).min(view.times.len().saturating_sub(1));
    if before >= after {
        return false;
    }
    let width = |at: usize| (item.samples.x1[at] - item.samples.x0[at]) as f64;
    if !(width(before) > 0.0 && width(after) > 0.0) {
        return false;
    }
    (width(after) / width(before)).ln().abs() * view.fps / (after - before) as f64 > FAST_ZOOM
}

/// The samples where a file of `size` is drawn over `ratio` times its pixels, shown, on the
/// frame, not blurred on purpose, not in a fast zoom and not covered (`footage.js upscaledSamples`).
fn upscaled_samples(
    view: &CheckView,
    item: &ViewItem,
    size: (f64, f64),
    ratio: f64,
    cover: bool,
) -> Vec<Sample> {
    let mut found = Vec::new();
    for (index, &time) in view.times.iter().enumerate() {
        let soft = item.blur >= SOFT_BLUR || item.samples.blur[index] as f64 >= SOFT_BLUR;
        if item.samples.opacity[index] < SHOWN || soft {
            continue;
        }
        let b = box_at(item, index);
        let (rx, ry) = ((b.x1 - b.x0) / size.0, (b.y1 - b.y0) / size.1);
        let magnified = if cover { rx.max(ry) } else { rx.min(ry) };
        let on_frame = b.x1 > 0.0 && b.y1 > 0.0 && b.x0 < view.width && b.y0 < view.height;
        if magnified <= ratio
            || !on_frame
            || zooming_fast(view, item, index)
            || covered_at(view, item, index)
        {
            continue;
        }
        found.push(Sample {
            index,
            time,
            magnified,
            area: b,
        });
    }
    found
}

struct UpShot {
    layer_id: String,
    size: (f64, f64),
    from: f64,
    to: f64,
    scale: f64,
    time: f64,
    across: i64,
    times: Vec<f64>,
    grids: Vec<Grid>,
    start: f64,
    blocks: Option<Blocks>,
    deblock: Option<Deblock>,
    blocks_after: Option<Blocks>,
}

fn upscale_shot(
    view: &CheckView,
    item: &ViewItem,
    size: (f64, f64),
    ratio: f64,
    cover: bool,
) -> Option<UpShot> {
    let samples = upscaled_samples(view, item, size, ratio, cover);
    if samples.is_empty() || samples.len() < view.times.len().min(2) {
        return None;
    }
    let peak = samples.iter().fold(&samples[0], |best, s| {
        if s.magnified > best.magnified {
            s
        } else {
            best
        }
    });
    let frame = Rect::new(0.0, 0.0, view.width, view.height);
    let at_peak: Vec<&Sample> = samples
        .iter()
        .filter(|s| s.magnified >= peak.magnified * AT_PEAK)
        .collect();
    let placed: Vec<(f64, Grid)> = spread(at_peak.len(), BLOCK_FRAMES)
        .into_iter()
        .filter_map(|i| {
            let sample = at_peak[i];
            let mut grid = source_grid(sample.area, size, cover)?;
            grid.area = intersection(
                intersection(view.visible_box_at(item, sample.index), frame),
                grid.area,
            );
            (area(grid.area) > 0.0).then_some((sample.time, grid))
        })
        .collect();
    if placed.is_empty() {
        return None;
    }
    let first = samples.iter().map(|s| s.time).fold(f64::INFINITY, f64::min);
    let last = samples
        .iter()
        .map(|s| s.time)
        .fold(f64::NEG_INFINITY, f64::max);
    let seen = peak.area.x1.min(view.width) - peak.area.x0.max(0.0);
    Some(UpShot {
        layer_id: item.source.layer_id.clone(),
        size,
        from: first,
        to: last + 1.0 / view.fps.max(1.0),
        scale: peak.magnified,
        time: peak.time,
        across: (seen.max(0.0) / peak.magnified).round() as i64,
        times: placed.iter().map(|p| p.0).collect(),
        grids: placed.iter().map(|p| p.1).collect(),
        start: first,
        blocks: None,
        deblock: None,
        blocks_after: None,
    })
}

/// Block steps of an upscaled shot on frames of the layer drawn alone, its grain left off.
fn upscale_blocks(
    drawer: &mut Drawer,
    doc: &Document,
    si: usize,
    shot: &UpShot,
    side: Option<f64>,
) -> Option<Blocks> {
    let drawn = without_grain(doc, si, &shot.layer_id);
    let scene = &drawn.scenes[si];
    let frames = drawer.draw(
        &drawn,
        scene,
        &shot.times,
        scene.width,
        Some(&shot.layer_id),
    );
    let pairs: Vec<(&Frame, Grid)> = frames
        .iter()
        .zip(shot.grids.iter())
        .filter_map(|(f, g)| f.as_ref().map(|f| (f, *g)))
        .collect();
    if pairs.is_empty() {
        return None;
    }
    match side {
        Some(s) => block_step(&pairs, s),
        None => blockiness(&pairs),
    }
}

fn deblock_upscaled(
    svc: &crate::AgentService,
    doc: &Document,
    op: &Value,
    fonts: &FontRegistry,
) -> Result<Reached, String> {
    let ids = layer_ids(op);
    let ratio = match op.get("ratio") {
        None | Some(Value::Null) => UPSCALE_MAX,
        Some(v) => match v.as_f64() {
            Some(r) if (1.0..=8.0).contains(&r) => r,
            _ => return Err("deblock_upscaled ratio is a number from 1 to 8.".into()),
        },
    };
    let remove = flag(op, "remove", "deblock_upscaled")?;
    let si = scene_index(doc, op)?;
    let scene = &doc.scenes[si];
    for id in &ids {
        if !scene.layers.iter().any(|l| &l.id == id) {
            return Err(format!("{id} is not in scene {}.", scene.name));
        }
    }
    let name = |id: &str| layer_name(scene, id);
    let (base, old) = take_off(doc, si, |layer, anim| {
        anim.ends_with(UPSCALE_SUFFIX) && (ids.is_empty() || ids.iter().any(|i| i == layer))
    });
    if remove {
        return Ok(Reached {
            document: base,
            notes: vec![format!(
                "deblock_upscaled: took off {old} deblock effect{}",
                plural(old)
            )],
        });
    }
    let base_scene = &base.scenes[si];
    let view = create_check_view(
        &base,
        &base_scene.id,
        &CheckViewOptions {
            fonts: Some(fonts),
            fps: None,
            reuse: true,
        },
    )
    .map_err(|e| format!("deblock_upscaled could not read the scene: {e}"))?;
    let mut drawer: Option<Drawer> = None;
    let mut shots: Vec<UpShot> = Vec::new();
    let mut left: Vec<String> = Vec::new();
    for item in view
        .items
        .iter()
        .filter(|i| own_item(i) && (ids.is_empty() || ids.contains(&i.source.layer_id)))
    {
        let layer_id = &item.source.layer_id;
        let Some(layer) = base_scene.layers.iter().find(|l| &l.id == layer_id) else {
            continue;
        };
        let cover = layer.layer_type == LayerType::Image;
        let Some(size) = media_size(svc, layer) else {
            if !ids.is_empty() {
                left.push(format!("{} (its file's size is unknown)", name(layer_id)));
            }
            continue;
        };
        let Some(mut shot) = upscale_shot(&view, item, size, ratio, cover) else {
            if !ids.is_empty() {
                let largest = upscaled_samples(&view, item, size, 0.0, cover)
                    .iter()
                    .map(|s| s.magnified)
                    .fold(0.0, f64::max);
                left.push(format!(
                    "{} (drawn at most {}x its file, not over {ratio}x)",
                    name(layer_id),
                    hundredth(largest)
                ));
            }
            continue;
        };
        if drawer.is_none() {
            drawer = Some(Drawer::new(svc, &base, "deblock_upscaled")?);
        }
        let Some(drawer) = drawer.as_mut() else {
            continue;
        };
        shot.blocks = upscale_blocks(drawer, &base, si, &shot, None);
        shot.deblock = deblock_for(shot.blocks, shot.scale);
        // The deblock starts with the layer's first other effect when that is earlier, so it
        // smooths the source's pixels before a curve lifts them or a grain is laid over them.
        shot.start = layer
            .animations
            .iter()
            .filter_map(|a| match a {
                Animation::Effect(e) if e.enabled != Some(false) => Some(e.start),
                _ => None,
            })
            .fold(shot.from, f64::min);
        shots.push(shot);
    }
    let duration = base_scene.duration;
    let end = |shot: &UpShot| shot.to.min(duration);
    let mut after = base.clone();
    let mut made = 0;
    for shot in shots.iter().filter(|s| s.deblock.is_some()) {
        let Some(d) = shot.deblock else {
            continue;
        };
        let layer = after.scenes[si]
            .layers
            .iter_mut()
            .find(|l| l.id == shot.layer_id)
            .ok_or_else(|| format!("No layer \"{}\".", shot.layer_id))?;
        let params = json!({ "radius": d.radius, "threshold": d.threshold });
        let id = format!("{}{UPSCALE_SUFFIX}", shot.layer_id);
        let mut added = effect(layer, "deblock", id, params, duration)?;
        if let Animation::Effect(e) = &mut added {
            e.start = hundredth(shot.start);
            e.duration = hundredth(end(shot) - shot.start).max(0.01);
        }
        layer.animations.insert(0, added);
        made += 1;
    }
    if made > 0
        && let Some(drawer) = drawer.as_mut()
    {
        for shot in shots.iter_mut().filter(|s| s.deblock.is_some()) {
            let side = shot.blocks.map(|b| b.side);
            shot.blocks_after = upscale_blocks(drawer, &after, si, shot, side);
        }
    }
    let shot_line = |shot: &UpShot| -> String {
        let frames = format!(
            "{} full-size frame{} of the layer alone, its grain left off",
            shot.times.len(),
            plural(shot.times.len())
        );
        let measured = match &shot.blocks {
            Some(b) => format!(
                "{} on {frames}",
                block_fact(b, shot.deblock, shot.blocks_after.as_ref())
            ),
            None => "no block step measured".to_string(),
        };
        let added = if shot.deblock.is_some() {
            format!(
                ", effect {}{UPSCALE_SUFFIX} over {} to {} s{}, first in the layer's effects",
                shot.layer_id,
                hundredth(shot.start),
                hundredth(end(shot)),
                if shot.start < shot.from {
                    format!(
                        " (drawn over {ratio}x from {} s; it starts with the layer's first effect so it runs before them)",
                        hundredth(shot.from)
                    )
                } else {
                    String::new()
                }
            )
        } else {
            String::new()
        };
        format!(
            "{} drawn {}x at {} s ({} of its {} px file across the {} px frame), {measured}{added}",
            name(&shot.layer_id),
            hundredth(shot.scale),
            hundredth(shot.time),
            shot.across,
            shot.size.0,
            view.width
        )
    };
    let kept = if left.is_empty() {
        String::new()
    } else {
        format!("; left alone: {}", left.join(", "))
    };
    let line = if shots.is_empty() {
        format!(
            "deblock_upscaled: nothing drawn over {ratio}x its file{}{kept}.",
            if ids.is_empty() { " in the scene" } else { "" }
        )
    } else {
        format!(
            "deblock_upscaled (shots drawn over {ratio}x their file): {}{kept}. Again replaces the effects, remove:true takes them off.",
            shots.iter().map(shot_line).collect::<Vec<_>>().join("; ")
        )
    };
    Ok(Reached {
        document: after,
        notes: vec![line],
    })
}

// ---------------------------------------------------------------- match_references

// The math of `engine/quality/exposureMatch.js`, the flow of `backend/agent/exposure-match.mjs`.

const MATCH_SUFFIX: &str = ".match-ref";
/// As reference_range: no bound moves on one reference's say-so.
const MATCH_REFS: usize = 2;
/// A dark shot aims at the middle of the references' lower third, never above their median.
const MATCH_AIM: f64 = 1.0 / 6.0;
const MATCH_MAX_STOPS: f64 = 3.0;
const MATCH_MAX_CONTRAST: f64 = 1.3;
/// The highlight roll-off: 1 bends from 54% sRGB, so a lift never clips skin to one white.
const MATCH_SHOULDER: f64 = 1.0;
/// Highlights that must not reach white: this percentile of the brightest channel.
const TOP_SHARE: f64 = 0.995;
/// Frames a shot and their width: 3 spread over the shot, 160 px wide.
const MATCH_PER_SHOT: usize = 3;
const MATCH_WIDTH: f64 = 160.0;
const MATCH_LISTED: usize = 8;

/// The spread of the saved references' brightness or contrast (0 to 1).
#[derive(Clone, Copy, Debug, PartialEq)]
struct Span {
    low: f64,
    high: f64,
    median: f64,
    n: usize,
}

#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Levels {
    brightness: Option<Span>,
    contrast: Option<Span>,
}

/// The saved references' brightness and contrast, each with MATCH_REFS or more measured
/// (`referenceLevels`).
fn reference_levels(looks: &[crate::references::RefLook]) -> Levels {
    let span = |values: Vec<f64>| {
        let mut sorted: Vec<f64> = values.into_iter().filter(|v| v.is_finite()).collect();
        sorted.sort_by(f64::total_cmp);
        (sorted.len() >= MATCH_REFS).then(|| Span {
            low: sorted[0],
            high: sorted[sorted.len() - 1],
            median: sorted[sorted.len() / 2],
            n: sorted.len(),
        })
    };
    Levels {
        brightness: span(looks.iter().map(|l| l.brightness).collect()),
        contrast: span(looks.iter().filter_map(|l| l.contrast).collect()),
    }
}

/// The level to bring a shot at `level` to, or None inside the range (or brighter, without
/// `lower`) (`aimFor`).
fn aim_for(level: f64, range: &Span, lower: bool) -> Option<f64> {
    if !level.is_finite() || (level >= range.low && level <= range.high) {
        return None;
    }
    if level > range.high && !lower {
        return None;
    }
    let span = range.high - range.low;
    Some(if level < range.low {
        (range.low + span * MATCH_AIM).min(range.median)
    } else {
        (range.high - span * MATCH_AIM).max(range.median)
    })
}

/// The table a color-grade {stops, shoulder, contrast} draws each sRGB channel with.
fn grade_table(stops: f64, contrast: f64) -> [u8; 256] {
    let gain = 2f64.powf(stops);
    std::array::from_fn(|value| {
        let v = value as f64 / 255.0;
        let exposed = if stops == 0.0 {
            v
        } else {
            to_srgb(roll_off(gain * to_linear(v), MATCH_SHOULDER))
        };
        ((contrast * (exposed - 0.5) + 0.5).clamp(0.0, 1.0) * 255.0).round() as u8
    })
}

/// Mean display luma (0 to 1) of a frame's pixels in [x0, x1) x [y0, y1), drawn through `table`.
fn mean_luma(
    frame: &Frame,
    table: &[u8; 256],
    (x0, y0, x1, y1): (usize, usize, usize, usize),
) -> f64 {
    let mut sum = 0.0;
    for y in y0..y1 {
        for x in x0..x1 {
            sum += luma(&frame.pixels, (y * frame.width + x) * 4, Some(table));
        }
    }
    sum / ((x1 - x0) * (y1 - y0)).max(1) as f64 / 255.0
}

/// 2 x the spread of the 16 x 9 cell lumas, 2 decimals (`motionPixels.js frameContrast`).
fn frame_contrast(frame: &Frame, table: &[u8; 256]) -> f64 {
    let (w, h) = (frame.width, frame.height);
    let mut means = Vec::with_capacity(144);
    for row in 0..9 {
        let y0 = row * h / 9;
        let y1 = ((row + 1) * h / 9).max(y0 + 1).min(h);
        for col in 0..16 {
            let x0 = col * w / 16;
            let x1 = ((col + 1) * w / 16).max(x0 + 1).min(w);
            means.push(mean_luma(frame, table, (x0, y0, x1, y1)));
        }
    }
    let n = means.len() as f64;
    let average = means.iter().sum::<f64>() / n;
    let squares = means.iter().map(|v| v * v).sum::<f64>() / n;
    (2.0 * (squares - average * average).max(0.0).sqrt() * 100.0).round() / 100.0
}

fn level_of(frames: &[Frame], table: &[u8; 256]) -> Option<f64> {
    let levels: Vec<f64> = frames
        .iter()
        .map(|f| mean_luma(f, table, (0, 0, f.width, f.height)))
        .collect();
    median(&levels)
}

fn contrast_of(frames: &[Frame], table: &[u8; 256]) -> Option<f64> {
    median(
        &frames
            .iter()
            .map(|f| frame_contrast(f, table))
            .collect::<Vec<_>>(),
    )
}

/// The brightest channel's TOP_SHARE percentile (0 to 1) over the frames.
fn top_of(frames: &[Frame], table: &[u8; 256]) -> f64 {
    let mut counts = [0usize; 256];
    let mut total = 0usize;
    for frame in frames {
        for px in frame.pixels.as_chunks::<4>().0 {
            let top = table[px[0] as usize]
                .max(table[px[1] as usize])
                .max(table[px[2] as usize]);
            counts[top as usize] += 1;
            total += 1;
        }
    }
    let mut seen = 0usize;
    for (value, count) in counts.iter().enumerate() {
        seen += count;
        if seen as f64 >= total as f64 * TOP_SHARE {
            return value as f64 / 255.0;
        }
    }
    1.0
}

/// The stops (to 0.05) that bring the frames' level nearest `target` with `contrast`.
fn solve_stops(frames: &[Frame], target: f64, contrast: f64) -> f64 {
    let (mut low, mut high) = (-MATCH_MAX_STOPS, MATCH_MAX_STOPS);
    for _ in 0..14 {
        let middle = (low + high) / 2.0;
        if level_of(frames, &grade_table(middle, contrast)).unwrap_or(0.0) < target {
            low = middle;
        } else {
            high = middle;
        }
    }
    (((low + high) / 2.0) * 20.0).round() / 20.0
}

#[derive(Clone, Debug)]
struct Matched {
    before: f64,
    after: f64,
    target: f64,
    stops: f64,
    contrast: f64,
}

/// The grade that brings one shot's frames inside the references' levels (`matchShot`).
fn match_shot(frames: &[Frame], levels: &Levels, lower: bool) -> Option<Matched> {
    let range = levels.brightness.as_ref()?;
    let plain = grade_table(0.0, 1.0);
    let before = level_of(frames, &plain)?;
    let target = aim_for(before, range, lower)?;
    let mut stops = solve_stops(frames, target, 1.0);
    let mut contrast = 1.0;
    // Contrast only when the shot is flatter than every reference after its exposure, and only as
    // far as its highlights leave room (contrast pivots at middle gray).
    if let Some(range) = levels.contrast {
        let exposed = grade_table(stops, 1.0);
        let flat = contrast_of(frames, &exposed).unwrap_or(0.0);
        if flat < range.low {
            let top = top_of(frames, &exposed);
            let room = if top > 0.5 {
                0.5 / (top - 0.5)
            } else {
                MATCH_MAX_CONTRAST
            };
            contrast = (MATCH_MAX_CONTRAST.min(room).min(range.low / flat.max(0.01)) * 20.0)
                .floor()
                / 20.0;
            if contrast > 1.0 {
                stops = solve_stops(frames, target, contrast);
            } else {
                contrast = 1.0;
            }
        }
    }
    if stops == 0.0 && contrast == 1.0 {
        return None;
    }
    Some(Matched {
        before,
        after: level_of(frames, &grade_table(stops, contrast))?,
        target,
        stops,
        contrast,
    })
}

/// One secant step on the real render (`correctStops`): the grade sits under overlays and the
/// finish, so the composite moves less than the model says.
fn correct_stops(before: f64, after: f64, stops: f64, target: f64) -> f64 {
    let linear = |v: f64| to_linear(v.clamp(0.0, 1.0));
    let gain = 2f64.powf(stops) - 1.0;
    if gain.abs() <= 1e-3 {
        return stops;
    }
    let content = (linear(after) - linear(before)) / gain;
    if content.is_nan() || content <= 0.0 {
        return stops;
    }
    let want = (linear(target) - (linear(before) - content)) / content;
    if want.is_nan() || want <= 0.0 {
        return stops;
    }
    ((want.log2() * 20.0).round() / 20.0).clamp(-MATCH_MAX_STOPS, MATCH_MAX_STOPS)
}

struct MatchShot {
    layer_id: String,
    times: Vec<f64>,
    first: f64,
}

/// The shots as the viewer sees them: each picture layer that is the top full-frame picture
/// somewhere, MATCH_PER_SHOT times spread over where it is (`sceneShots`).
fn match_shots(view: &CheckView, ids: &[String]) -> Vec<MatchShot> {
    let pictures: Vec<&ViewItem> = kino_quality::techniques::plates(view)
        .into_iter()
        .filter(|i| {
            is_picture(i) && !i.source.layer_id.is_empty() && i.source.component_path.is_none()
        })
        .collect();
    let mut shown: Vec<(usize, Vec<f64>)> = Vec::new();
    for (index, time) in view.times.iter().enumerate() {
        let mut top: Option<(usize, &ViewItem)> = None;
        for (at, item) in pictures.iter().enumerate() {
            if item.samples.opacity[index] >= 0.9 && top.is_none_or(|(_, t)| item.z > t.z) {
                top = Some((at, item));
            }
        }
        let Some((at, _)) = top else { continue };
        match shown.iter_mut().find(|(a, _)| *a == at) {
            Some((_, times)) => times.push(*time),
            None => shown.push((at, vec![*time])),
        }
    }
    let mut shots: Vec<MatchShot> = shown
        .into_iter()
        .filter(|(at, _)| ids.is_empty() || ids.contains(&pictures[*at].source.layer_id))
        .map(|(at, times)| {
            let mut picked: Vec<f64> = Vec::new();
            for step in 0..MATCH_PER_SHOT {
                let i = ((((step as f64 + 0.5) / MATCH_PER_SHOT as f64) * times.len() as f64)
                    .floor() as usize)
                    .min(times.len() - 1);
                if !picked.contains(&times[i]) {
                    picked.push(times[i]);
                }
            }
            MatchShot {
                layer_id: pictures[at].source.layer_id.clone(),
                times: picked,
                first: times[0],
            }
        })
        .collect();
    shots.sort_by(|a, b| a.first.total_cmp(&b.first));
    shots
}

/// The document with each matched shot's grade <layer>.match-ref on its layer.
fn with_match_grades(
    base: &Document,
    si: usize,
    matched: &[(usize, Matched)],
    shots: &[MatchShot],
) -> Result<Document, String> {
    let mut next = base.clone();
    let duration = next.scenes[si].duration;
    for (shot, m) in matched {
        let id = &shots[*shot].layer_id;
        let layer = next.scenes[si]
            .layers
            .iter_mut()
            .find(|l| &l.id == id)
            .ok_or_else(|| format!("No layer \"{id}\"."))?;
        let mut params = json!({ "stops": m.stops, "shoulder": MATCH_SHOULDER });
        if m.contrast != 1.0 {
            params["contrast"] = json!(m.contrast);
        }
        let grade = effect(
            layer,
            "color-grade",
            format!("{id}{MATCH_SUFFIX}"),
            params,
            duration,
        )?;
        layer.animations.push(grade);
    }
    Ok(next)
}

fn match_remove(doc: &Document, op: &Value) -> Result<Reached, String> {
    let si = scene_index(doc, op)?;
    let ids = layer_ids(op);
    let (next, count) = take_off(doc, si, |layer, anim| {
        anim.ends_with(MATCH_SUFFIX) && (ids.is_empty() || ids.iter().any(|i| i == layer))
    });
    let label = doc.scenes[si].name.clone();
    Ok(Reached {
        document: next,
        notes: vec![format!(
            "match_references {label}: took off {count} match grade{}",
            plural(count)
        )],
    })
}

fn match_references(
    svc: &crate::AgentService,
    doc: &Document,
    op: &Value,
    fonts: &FontRegistry,
    saved: &[String],
) -> Result<Reached, String> {
    let lower = flag(op, "lower", "match_references")?;
    let si = scene_index(doc, op)?;
    let ids = layer_ids(op);
    let label = doc.scenes[si].name.clone();
    let data_dir = &svc.config().data_dir;
    let looks: Vec<crate::references::RefLook> = saved
        .iter()
        .filter_map(|id| {
            crate::references::ref_look(data_dir, id).or_else(|| {
                let dna = crate::footage_compose::load_cached_ref_dna(svc, id)?;
                Some(crate::references::RefLook {
                    brightness: f64::from(dna.grade.midtones.l).clamp(0.05, 0.95),
                    contrast: Some(f64::from(dna.grade.contrast_s).clamp(0.05, 1.0)),
                    dark_share: None,
                })
            })
        })
        .collect();
    let levels = reference_levels(&looks);
    let Some(range) = levels.brightness else {
        return Ok(Reached {
            document: doc.clone(),
            notes: vec![format!(
                "match_references {label}: needs 2 saved references with a measured brightness ({} now): save them with library {{topic:\"inspire\"}}",
                looks.len()
            )],
        });
    };
    let (base, _) = take_off(doc, si, |layer, anim| {
        anim.ends_with(MATCH_SUFFIX) && (ids.is_empty() || ids.iter().any(|i| i == layer))
    });
    let scene = &base.scenes[si];
    let name = |id: &str| layer_name(scene, id);
    let view = create_check_view(
        &base,
        &scene.id,
        &CheckViewOptions {
            fonts: Some(fonts),
            fps: None,
            reuse: true,
        },
    )
    .map_err(|e| format!("match_references could not read the scene: {e}"))?;
    let shots = match_shots(&view, &ids);
    let times: Vec<f64> = shots.iter().flat_map(|s| s.times.clone()).collect();
    let width = MATCH_WIDTH.min(view.width);
    let mut drawer = Drawer::new(svc, &base, "match_references")?;
    let frames = if times.is_empty() {
        Vec::new()
    } else {
        drawer.draw(&base, scene, &times, width, None)
    };
    let shot_frames = |frames: &[Option<Frame>], at: usize, count: usize| -> Vec<Frame> {
        (at..at + count)
            .filter_map(|i| frames.get(i).cloned().flatten())
            .collect()
    };
    let mut matched: Vec<(usize, Matched)> = Vec::new();
    let mut brighter: Vec<usize> = Vec::new();
    let mut offsets = Vec::with_capacity(shots.len());
    let mut offset = 0;
    for (index, shot) in shots.iter().enumerate() {
        offsets.push(offset);
        let own = shot_frames(&frames, offset, shot.times.len());
        offset += shot.times.len();
        match match_shot(&own, &levels, lower) {
            Some(m) => matched.push((index, m)),
            None => {
                if !lower && !own.is_empty() && match_shot(&own, &levels, true).is_some() {
                    brighter.push(index);
                }
            }
        }
    }
    // The real render: each matched shot's level as drawn with its grade, one correction where it
    // misses its aim by more than 2 levels of 255, and the receipt's "after" is what it shows.
    let plain = grade_table(0.0, 1.0);
    let mut rendered = |doc: &Document, matched: &mut [(usize, Matched)]| {
        let drawn = drawer.draw(doc, &doc.scenes[si], &times, width, None);
        for (shot, m) in matched.iter_mut() {
            let own = shot_frames(&drawn, offsets[*shot], shots[*shot].times.len());
            if let Some(level) = level_of(&own, &plain) {
                m.after = level;
            }
        }
    };
    let mut after = base.clone();
    if !matched.is_empty() {
        after = with_match_grades(&base, si, &matched, &shots)?;
        rendered(&after, &mut matched);
        let mut changed = false;
        for (_, m) in matched.iter_mut() {
            if (m.after - m.target).abs() * 255.0 <= 2.0 {
                continue;
            }
            let stops = correct_stops(m.before, m.after, m.stops, m.target);
            if stops != m.stops {
                m.stops = stops;
                changed = true;
            }
        }
        if changed {
            after = with_match_grades(&base, si, &matched, &shots)?;
            rendered(&after, &mut matched);
        }
    }
    let refs_line = format!(
        "your {} references {} to {} (median {})",
        range.n,
        levels255(range.low),
        levels255(range.high),
        levels255(range.median)
    );
    let shot_line = |(shot, m): &(usize, Matched)| {
        format!(
            "{} {} to {} ({}{} stops{})",
            name(&shots[*shot].layer_id),
            levels255(m.before),
            levels255(m.after),
            if m.stops > 0.0 { "+" } else { "" },
            m.stops,
            if m.contrast != 1.0 {
                format!(", contrast {}", m.contrast)
            } else {
                String::new()
            }
        )
    };
    let inside = shots.len() - matched.len() - brighter.len();
    let kept = if brighter.is_empty() {
        String::new()
    } else {
        format!(
            "; {} brighter than every reference kept ({}{}: lower:true brings them down)",
            brighter.len(),
            brighter
                .iter()
                .take(4)
                .map(|&i| name(&shots[i].layer_id))
                .collect::<Vec<_>>()
                .join(", "),
            if brighter.len() > 4 { ", ..." } else { "" }
        )
    };
    let line = if matched.is_empty() {
        format!(
            "match_references {label}: no shot is {} {refs_line}; nothing changed ({inside} inside{kept}).",
            if lower { "outside" } else { "darker than" }
        )
    } else {
        format!(
            "match_references {label}: mean brightness of 255, {refs_line}: {}{}{}{kept}. Exposure only (no color); each grade is <layer>{MATCH_SUFFIX}: match_references {{remove:true}} or delete_animation takes it off.",
            matched
                .iter()
                .take(MATCH_LISTED)
                .map(shot_line)
                .collect::<Vec<_>>()
                .join(", "),
            if matched.len() > MATCH_LISTED {
                format!(", and {} more", matched.len() - MATCH_LISTED)
            } else {
                String::new()
            },
            if inside > 0 {
                format!(
                    "; {inside} shot{} already inside, left alone",
                    plural(inside)
                )
            } else {
                String::new()
            }
        )
    };
    Ok(Reached {
        document: after,
        notes: vec![line],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::references::RefLook;

    /// A dark flat shot rises to the lower third of the references' range (never past their
    /// median), with contrast only up to the references' flattest.
    #[test]
    fn a_dark_shot_is_matched_to_the_references_lower_third() {
        let look = |brightness, contrast| RefLook {
            brightness,
            contrast: Some(contrast),
            dark_share: None,
        };
        let levels = reference_levels(&[look(0.3, 0.2), look(0.6, 0.4), look(0.45, 0.3)]);
        let range = levels.brightness.expect("2 or more");
        assert_eq!(
            (range.low, range.high, range.median, range.n),
            (0.3, 0.6, 0.45, 3)
        );
        assert_eq!(aim_for(0.5, &range, false), None);
        assert_eq!(aim_for(0.8, &range, false), None);
        assert!((aim_for(0.1, &range, false).expect("dark") - 0.35).abs() < 1e-9);
        assert!((aim_for(0.8, &range, true).expect("lower") - 0.55).abs() < 1e-9);
        // Half the frame at 20, half at 40 of 255: dark and flat.
        let mut pixels = Vec::new();
        for y in 0..18 {
            for _ in 0..32 {
                let v = if y < 9 { 20 } else { 40 };
                pixels.extend_from_slice(&[v, v, v, 255]);
            }
        }
        let frame = Frame {
            width: 32,
            height: 18,
            pixels,
        };
        let matched = match_shot(&[frame], &levels, false).expect("matched");
        assert!(matched.stops > 1.0, "{matched:?}");
        assert!((matched.after - 0.35).abs() < 0.02, "{matched:?}");
        assert!(matched.contrast > 1.0 && matched.contrast <= MATCH_MAX_CONTRAST);
    }
}
