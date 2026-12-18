//! Where the scene's own background shows between two full-frame shots, and the full-frame
//! pictures that leave a strip of the frame uncovered: a port of engine/quality/bareGaps.js
//! (bareGaps, closeGap, bareStrips) and the check lines of backend/agent/service-sketches.mjs
//! (bareGapLines, bareStripLines). Facts for check's answer, never a rule or a finding.
//!
//! Cover at a point of the frame is 1 - the product of (1 - opacity) over the layers drawn there
//! (normal blend); the frame's cover is the mean over a 16 by 9 grid of points. Under half is
//! "bare". A layer is placed by its world matrix (groups, pushes, slides and tilts count).
//!
//! A shot's brightness: a rectangle's fill, or a video's or image's mean color on one small frame
//! of its file (shot-color.mjs boxColor, shot_brightness), read only for the lines written.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use kino_anim::EvalContext;
use kino_geom::{Affine2D, RectangleSpec, pivot_of, resolved_corner_radii};
use kino_render_gpu::ExternalLayerSource;
use kino_schema::{Animation, Layer, LayerType, MaskMode, Paint, Scene};
use kino_store::{AgentCodes, MediaLibrary, parse_media_source};

use crate::refs::ref_name;
use crate::stage_media::StageMedia;

/// Cover under this is a bare frame.
const HALF: f64 = 0.5;
/// A shot counts as whole once one layer is this opaque and covers WIDE of the frame.
const WHOLE: f64 = 0.99;
const WIDE: f64 = 0.9;
/// How far ahead (s) the whole shot is looked for after the gap.
const LOOK_AHEAD: f64 = 2.0;
const COLUMNS: usize = 16;
const ROWS: usize = 9;
/// A strip under this many px is rounding, not a gap.
const STRIP_PX: f64 = 2.0;
/// A picture that covers this share of the frame is read as meant to fill it.
const FILLS: f64 = 0.8;
const SAMPLES: usize = 5;
/// At most this many lines of each kind.
const BARE_LINES: usize = 2;
const STRIP_LINES: usize = 2;
/// The frame rate the stretches are measured at.
const FPS: f64 = 30.0;

fn round_to(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale + 0.0
}

/// `value > floor`, false for NaN (the original's `!(value > floor)` guards read as `!over`).
fn over(value: f64, floor: f64) -> bool {
    value.partial_cmp(&floor) == Some(std::cmp::Ordering::Greater)
}

/// `value >= floor`, false for NaN.
fn at_least(value: f64, floor: f64) -> bool {
    matches!(
        value.partial_cmp(&floor),
        Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
    )
}

fn sec(value: f64) -> String {
    format!("{}", round_to(value, 2))
}

fn is_picture(layer: &Layer) -> bool {
    matches!(
        layer.layer_type,
        LayerType::Video | LayerType::Image | LayerType::Rectangle
    )
}

/// The original's `enabled !== false`, `mask` and `maskId`: fields the native schema keeps in extra.
fn enabled(layer: &Layer) -> bool {
    layer.extra.get("enabled").and_then(|v| v.as_bool()) != Some(false)
}

fn masked_by_field(layer: &Layer) -> bool {
    ["mask", "maskId"].iter().any(|key| {
        layer
            .extra
            .get(*key)
            .is_some_and(|v| !v.is_null() && v != false)
    })
}

fn flat(layer: &Layer) -> Vec<Animation> {
    kino_anim::enabled_animations(&layer.animations).unwrap_or_default()
}

fn opacities(animation: &Animation) -> (Option<f64>, Option<f64>, f64) {
    match animation {
        Animation::In(a) | Animation::Out(a) | Animation::Custom(a) => (
            a.from.get("opacity").and_then(|v| v.as_f64()),
            a.to.get("opacity").and_then(|v| v.as_f64()),
            a.duration,
        ),
        _ => (None, None, 0.0),
    }
}

struct MaskRef<'a> {
    mask: &'a Layer,
    group: Option<&'a Layer>,
    container: usize,
}

struct Entry<'a> {
    layer: &'a Layer,
    parents: Vec<&'a Layer>,
    masks: Vec<MaskRef<'a>>,
}

/// The layers that can cover the frame: pictures and fills drawn normally, with the masks that clip them.
fn candidates<'a>(scene: &'a Scene) -> Vec<Entry<'a>> {
    let all = &scene.layers;
    let by_id: HashMap<&str, &Layer> = all.iter().map(|l| (l.id.as_str(), l)).collect();
    let mut children: HashMap<Option<&str>, Vec<&Layer>> = HashMap::new();
    for layer in all {
        let parent = layer
            .parent_id
            .as_deref()
            .filter(|id| by_id.contains_key(id));
        children.entry(parent).or_default().push(layer);
    }
    let chain = |layer: &'a Layer| -> Vec<&'a Layer> {
        let mut parents: Vec<&Layer> = Vec::new();
        let mut next = layer.parent_id.as_deref().and_then(|id| by_id.get(id));
        while let Some(parent) = next {
            if parents.iter().any(|p| p.id == parent.id) || parents.len() >= 12 {
                break;
            }
            parents.push(parent);
            next = parent.parent_id.as_deref().and_then(|id| by_id.get(id));
        }
        parents
    };
    let masks_of = |layer: &'a Layer, parents: &[&'a Layer]| -> Vec<MaskRef<'a>> {
        let mut masks = Vec::new();
        let path: Vec<&Layer> = std::iter::once(layer)
            .chain(parents.iter().copied())
            .collect();
        for i in 0..path.len() {
            let node = path[i];
            let container = path.get(i + 1).copied();
            let empty = Vec::new();
            let siblings = children
                .get(&container.map(|c| c.id.as_str()))
                .unwrap_or(&empty);
            let Some(index) = siblings.iter().position(|s| s.id == node.id) else {
                continue;
            };
            let group_mask = container
                .filter(|c| c.is_mask_group)
                .and_then(|_| siblings.iter().position(|s| s.is_mask));
            if let Some(at) = group_mask.filter(|at| index > *at) {
                masks.push(MaskRef {
                    mask: siblings[at],
                    group: container,
                    container: i,
                });
            }
            if node.visible {
                let floor = group_mask.filter(|at| index > *at).map_or(0, |at| at + 1);
                for prev in (floor..index).rev() {
                    if !siblings[prev].visible {
                        continue;
                    }
                    if siblings[prev].is_mask {
                        masks.push(MaskRef {
                            mask: siblings[prev],
                            group: None,
                            container: i,
                        });
                    }
                    break;
                }
            }
        }
        masks
    };
    all.iter()
        .filter(|layer| {
            is_picture(layer)
                && enabled(layer)
                && !layer.is_mask
                && (layer.blend_mode.is_empty() || layer.blend_mode == "normal")
                && !masked_by_field(layer)
        })
        .filter_map(|layer| {
            let parents = chain(layer);
            if parents
                .iter()
                .any(|parent| !enabled(parent) || masked_by_field(parent))
            {
                return None;
            }
            let masks = masks_of(layer, &parents);
            Some(Entry {
                layer,
                parents,
                masks,
            })
        })
        .collect()
}

/// Whether a layer has no animation but Show and Hide (its state is then its own, read cheaply).
fn plain(layer: &Layer) -> bool {
    kino_anim::flatten_animations(&layer.animations, false)
        .unwrap_or_default()
        .iter()
        .all(|a| matches!(a, Animation::Hide(_) | Animation::Show(_)))
}

/// The windows `[start, end]` in which a layer's animations change it, or `None` when one of them
/// may change it outside its own window (an effect, a counter, staggered units): then every time
/// is evaluated.
fn windows_of(layer: &Layer) -> Option<Vec<(f64, f64)>> {
    if !layer.playback_windows.is_empty() {
        return None;
    }
    // Staggered units (letters, words) run past the window; only text has them.
    let units = layer.layer_type == LayerType::Text;
    let mut windows = Vec::new();
    for animation in kino_anim::enabled_animations(&layer.animations).ok()? {
        match &animation {
            Animation::Hide(_) | Animation::Show(_) => {}
            Animation::In(a) | Animation::Out(a) | Animation::Custom(a)
                if (!units
                    || (a.stagger.unwrap_or(0.0) == 0.0
                        && a.delays.as_ref().is_none_or(|d| d.is_empty())))
                    && a.start.is_finite()
                    && a.duration.is_finite() =>
            {
                windows.push((a.start, a.start + a.duration.max(0.0)));
            }
            _ => return None,
        }
    }
    Some(windows)
}

/// What Hide, Show and the media's own window leave visible at `time` (evaluate_layer's
/// `visible` for a layer without playback windows).
fn visible_at(layer: &Layer, time: f64) -> bool {
    kino_anim::resolve_playback(layer, time).visible
        && kino_anim::media_frame_state(layer, time).visible
        && kino_anim::visible_by_operations(&layer.animations, time)
}

struct Memo {
    plain: bool,
    windows: Option<Vec<(f64, f64)>>,
    last: Option<(usize, Rc<Layer>)>,
}

/// Evaluated layers kept across the frames of one pass: between two animation windows a layer's
/// state holds, so it is evaluated once per quiet stretch and its visibility read per frame.
#[derive(Default)]
struct Evaluator<'a> {
    memo: RefCell<HashMap<&'a str, Memo>>,
}

impl<'a> Evaluator<'a> {
    /// The layer's state at `time` (`None`: the layer itself, only Show and Hide on it) and
    /// whether it is visible.
    fn state(&self, layer: &'a Layer, time: f64) -> (Option<Rc<Layer>>, bool) {
        let full = || match kino_anim::evaluate_layer(layer, time, &EvalContext::layer_default()) {
            Ok(state) => {
                let visible = state.visible;
                (Some(Rc::new(state)), visible)
            }
            Err(_) => (Some(Rc::new(layer.clone())), false),
        };
        let mut memo = self.memo.borrow_mut();
        let entry = memo.entry(layer.id.as_str()).or_insert_with(|| {
            let plain = plain(layer);
            Memo {
                plain,
                windows: if plain { None } else { windows_of(layer) },
                last: None,
            }
        });
        if entry.plain {
            return (
                None,
                kino_anim::visible_by_operations(&layer.animations, time),
            );
        }
        let Some(windows) = &entry.windows else {
            return full();
        };
        if windows
            .iter()
            .any(|(start, end)| time >= start - 1e-6 && time <= end + 1e-6)
        {
            return full();
        }
        let key = windows.iter().filter(|(_, end)| *end < time).count();
        if let Some((kept, state)) = &entry.last
            && *kept == key
        {
            return (Some(state.clone()), visible_at(layer, time));
        }
        let (state, visible) = full();
        if let Some(state) = &state {
            entry.last = Some((key, state.clone()));
        }
        (state, visible)
    }
}

/// One time's evaluated layers, by id: `None` is the layer itself (only Show and Hide on it).
struct States<'a, 'e> {
    time: f64,
    eval: &'e Evaluator<'a>,
    kept: HashMap<&'a str, (Option<Rc<Layer>>, bool)>,
}

impl<'a, 'e> States<'a, 'e> {
    fn new(time: f64, eval: &'e Evaluator<'a>) -> Self {
        Self {
            time,
            eval,
            kept: HashMap::new(),
        }
    }

    /// The layer's state at this time and whether it is visible.
    fn of<'s>(&'s mut self, layer: &'a Layer) -> (&'s Layer, bool) {
        let (time, eval) = (self.time, self.eval);
        let (state, visible) = self
            .kept
            .entry(layer.id.as_str())
            .or_insert_with(|| eval.state(layer, time));
        match state {
            Some(state) => (&**state, *visible),
            None => (layer, *visible),
        }
    }
}

enum Mask {
    Blocked,
    Clip {
        back: Affine2D,
        contains: Shape,
        factor: f64,
        invert: bool,
    },
}

enum Shape {
    Rect {
        width: f64,
        height: f64,
        corners: [f64; 4],
    },
    Ellipse {
        rx: f64,
        ry: f64,
    },
    Nothing,
}

impl Shape {
    fn contains(&self, x: f64, y: f64) -> bool {
        const EPS: f64 = 1e-9;
        match *self {
            Shape::Nothing => false,
            Shape::Ellipse { rx, ry } => {
                ((x - rx) / rx).powi(2) + ((y - ry) / ry).powi(2) <= 1.0 + EPS
            }
            Shape::Rect {
                width,
                height,
                corners: [tl, tr, br, bl],
            } => {
                if !width.is_finite()
                    || width <= 0.0
                    || !height.is_finite()
                    || height <= 0.0
                    || x < -EPS
                    || y < -EPS
                    || x > width + EPS
                    || y > height + EPS
                {
                    return false;
                }
                let corner = |r: f64, cx: f64, cy: f64| {
                    r <= 0.0
                        || (x - cx).powi(2) + (y - cy).powi(2) <= r * r + EPS * (r * r).max(1.0)
                };
                if x < tl && y < tl {
                    corner(tl, tl, tl)
                } else if x > width - tr && y < tr {
                    corner(tr, width - tr, tr)
                } else if x > width - br && y > height - br {
                    corner(br, width - br, height - br)
                } else if x < bl && y > height - bl {
                    corner(bl, bl, height - bl)
                } else {
                    true
                }
            }
        }
    }
}

/// Mask weight (0 to 1) of a paint under `mode`.
fn paint_mask_factor(paint: &Paint, mode: MaskMode, invert: bool) -> f64 {
    let weight = |color: &str| {
        let Some([r, g, b, a]) = kino_quality::check_view::hex_rgba(color) else {
            return 0.0;
        };
        let alpha = f64::from(a) / 255.0;
        match mode {
            MaskMode::Alpha => alpha,
            MaskMode::Luminance => {
                (0.2126 * f64::from(r) + 0.7152 * f64::from(g) + 0.0722 * f64::from(b)) / 255.0
                    * alpha
            }
        }
    };
    match paint {
        Paint::Solid(color) => weight(color),
        Paint::Gradient(gradient) => {
            let values = gradient.stops.iter().map(|stop| weight(&stop.color));
            if gradient.stops.is_empty() {
                0.0
            } else if invert {
                values.fold(f64::NEG_INFINITY, f64::max)
            } else {
                values.fold(f64::INFINITY, f64::min)
            }
        }
    }
}

/// The shape a mask state clips with, or `None` when it cannot be tested (a running reveal).
fn mask_shape(state: &Layer) -> Option<Shape> {
    let progress = state
        .extra
        .get("reveal")
        .and_then(|r| r.get("progress"))
        .and_then(|p| p.as_f64());
    if progress.is_some_and(|p| p < 1.0 - 1e-6) {
        return None;
    }
    match state.layer_type {
        LayerType::Rectangle => {
            let corners = resolved_corner_radii(&RectangleSpec {
                width: state.width,
                height: state.height,
                radius: state.radius,
                corner_radii: state.corner_radii,
            })
            .unwrap_or([0.0; 4]);
            Some(Shape::Rect {
                width: state.width,
                height: state.height,
                corners,
            })
        }
        LayerType::Ellipse if !over(state.donut, 0.0) && state.sweep >= 1.0 - 1e-6 => {
            let (rx, ry) = (state.width / 2.0, state.height / 2.0);
            if !over(rx, 0.0) || !over(ry, 0.0) {
                return Some(Shape::Nothing);
            }
            Some(Shape::Ellipse { rx, ry })
        }
        _ => None,
    }
}

/// One mask at `time` in its container's world space: `None` lets everything through.
fn evaluate_mask<'a>(
    mask: &MaskRef<'a>,
    container: Affine2D,
    states: &mut States<'a, '_>,
) -> Option<Mask> {
    if kino_anim::mask_switched_off(mask.mask, states.time, false) {
        return None;
    }
    let (invert, mode) = kino_anim::mask_style(mask.mask, mask.group);
    let (state, _) = states.of(mask.mask);
    let opacity = if state.opacity.is_finite() {
        state.opacity.clamp(0.0, 1.0)
    } else {
        1.0
    };
    let factor = if state.fill_enabled {
        paint_mask_factor(&state.fill, mode, invert) * opacity
    } else {
        0.0
    };
    if factor <= 0.0 {
        return (!invert).then_some(Mask::Blocked);
    }
    let Some(contains) = mask_shape(state) else {
        return Some(Mask::Blocked);
    };
    let Some(back) = container
        .multiply(kino_ops::layer_matrix_of(state))
        .inverse()
    else {
        return (!invert).then_some(Mask::Blocked);
    };
    Some(Mask::Clip {
        back,
        contains,
        factor,
        invert,
    })
}

struct World {
    width: f64,
    height: f64,
    anchor: Option<[f64; 2]>,
    opacity: f64,
    matrix: Affine2D,
    masks: Vec<(Affine2D, Shape, f64, bool)>,
}

/// One entry as drawn: its opacity down the groups, its box-to-frame matrix and active masks, or
/// `None` when it (or a group above it) is hidden, clear or masked out.
fn world_of<'a>(entry: &Entry<'a>, states: &mut States<'a, '_>) -> Option<World> {
    let (state, visible) = states.of(entry.layer);
    if !visible || !entry.layer.visible {
        return None;
    }
    let mut opacity = if state.opacity.is_finite() {
        state.opacity
    } else {
        1.0
    };
    let (width, height, anchor) = (state.width, state.height, state.anchor);
    let own = kino_ops::layer_matrix_of(state);
    let mut matrix = Affine2D::IDENTITY;
    // The matrix of the container at each depth (index i: parents[i]'s, the last the frame's).
    let mut containers = if entry.masks.is_empty() {
        Vec::new()
    } else {
        vec![Affine2D::IDENTITY; entry.parents.len() + 1]
    };
    for i in (0..entry.parents.len()).rev() {
        let parent = entry.parents[i];
        let (parent_state, parent_visible) = states.of(parent);
        if !parent_visible || !parent.visible {
            return None;
        }
        if parent_state.opacity.is_finite() {
            opacity *= parent_state.opacity;
        }
        matrix = matrix.multiply(kino_ops::layer_matrix_of(parent_state));
        if let Some(slot) = containers.get_mut(i) {
            *slot = matrix;
        }
    }
    let opacity = opacity.clamp(0.0, 1.0);
    if opacity <= 0.0 {
        return None;
    }
    let mut masks = Vec::new();
    for mask in &entry.masks {
        let container = containers
            .get(mask.container)
            .copied()
            .unwrap_or(Affine2D::IDENTITY);
        match evaluate_mask(mask, container, states) {
            Some(Mask::Blocked) => return None,
            Some(Mask::Clip {
                back,
                contains,
                factor,
                invert,
            }) => masks.push((back, contains, factor, invert)),
            None => {}
        }
    }
    Some(World {
        width,
        height,
        anchor,
        opacity,
        matrix: matrix.multiply(own),
        masks,
    })
}

struct Drawn<'a> {
    layer: &'a Layer,
    opacity: f64,
    covered: Vec<usize>,
    opacities: Option<Vec<f64>>,
}

/// The layers as drawn at `time`, with the grid points each covers.
fn drawn<'a>(
    entries: &[&Entry<'a>],
    time: f64,
    grid: &[(f64, f64)],
    eval: &Evaluator<'a>,
) -> Vec<Drawn<'a>> {
    let mut states = States::new(time, eval);
    let mut result = Vec::new();
    for entry in entries {
        let Some(world) = world_of(entry, &mut states) else {
            continue;
        };
        let Some(back) = world.matrix.inverse() else {
            continue;
        };
        let inside = |px: f64, py: f64| {
            let local = back.transform_point(px, py);
            local.x >= 0.0 && local.x <= world.width && local.y >= 0.0 && local.y <= world.height
        };
        let mut covered = Vec::new();
        if world.masks.is_empty() {
            for (index, &(px, py)) in grid.iter().enumerate() {
                if inside(px, py) {
                    covered.push(index);
                }
            }
            if !covered.is_empty() {
                result.push(Drawn {
                    layer: entry.layer,
                    opacity: world.opacity,
                    covered,
                    opacities: None,
                });
            }
            continue;
        }
        let mut opacities = Vec::new();
        let mut sum = 0.0;
        for (index, &(px, py)) in grid.iter().enumerate() {
            if !inside(px, py) {
                continue;
            }
            let mut point = world.opacity;
            for (mask_back, shape, factor, invert) in &world.masks {
                let at = mask_back.transform_point(px, py);
                let hit = shape.contains(at.x, at.y);
                point *= match (invert, hit) {
                    (true, true) => 1.0 - factor,
                    (true, false) => 1.0,
                    (false, true) => *factor,
                    (false, false) => 0.0,
                };
                if point <= 0.0 {
                    break;
                }
            }
            if point > 0.0 {
                covered.push(index);
                opacities.push(point);
                sum += point;
            }
        }
        if !covered.is_empty() {
            let opacity = sum / covered.len() as f64;
            result.push(Drawn {
                layer: entry.layer,
                opacity,
                covered,
                opacities: Some(opacities),
            });
        }
    }
    result
}

struct Shown<'a> {
    layer: &'a Layer,
    opacity: f64,
    share: f64,
}

/// The frame as composited at `time`: its cover and what is shown.
fn frame_at<'a>(
    entries: &[&Entry<'a>],
    time: f64,
    grid: &[(f64, f64)],
    eval: &Evaluator<'a>,
) -> (f64, Vec<Shown<'a>>) {
    let mut left = vec![1.0_f64; grid.len()];
    let shown = drawn(entries, time, grid, eval);
    for item in &shown {
        match &item.opacities {
            Some(values) => {
                for (i, &index) in item.covered.iter().enumerate() {
                    left[index] *= 1.0 - values[i];
                }
            }
            None => {
                for &index in &item.covered {
                    left[index] *= 1.0 - item.opacity;
                }
            }
        }
    }
    let cover = 1.0 - left.iter().sum::<f64>() / grid.len() as f64;
    let share = |n: usize| n as f64 / grid.len() as f64;
    (
        cover,
        shown
            .into_iter()
            .map(|item| Shown {
                layer: item.layer,
                opacity: item.opacity,
                share: share(item.covered.len()),
            })
            .collect(),
    )
}

fn grid_of(scene: &Scene) -> Vec<(f64, f64)> {
    let mut grid = Vec::with_capacity(COLUMNS * ROWS);
    for row in 0..ROWS {
        for column in 0..COLUMNS {
            grid.push((
                (column as f64 + 0.5) / COLUMNS as f64 * scene.width,
                (row as f64 + 0.5) / ROWS as f64 * scene.height,
            ));
        }
    }
    grid
}

fn on(layer: &Layer, frame: i64) -> bool {
    layer.visible && kino_anim::visible_by_operations(&layer.animations, frame as f64 / FPS)
}

/// Whether words or a shape come on inside the stretch from frame `first` to `end`: then the
/// background there is a card made for it, not a gap.
fn card_in(scene: &Scene, first: i64, end: i64, edge: Option<&str>) -> bool {
    let middle = ((first + end - 1) as f64 / 2.0).round() as i64;
    scene.layers.iter().any(|layer| {
        !is_picture(layer)
            && !matches!(
                layer.layer_type,
                LayerType::Audio | LayerType::Group | LayerType::Component
            )
            && enabled(layer)
            && !layer.is_mask
            && on(layer, middle)
            && (edge == Some("start")
                || (!on(layer, first - 1) && (edge == Some("end") || !on(layer, end))))
    })
}

fn fades_in(layer: Option<&Layer>, at: f64) -> bool {
    layer.is_some_and(|layer| {
        flat(layer).iter().any(|a| {
            let (from, to, _) = opacities(a);
            from.is_some_and(|f| f < 1.0) && to == Some(1.0) && (a.start() - at).abs() <= 1.5 / FPS
        })
    })
}

fn fades_out(layer: &Layer, time: f64) -> bool {
    flat(layer).iter().any(|a| {
        let (from, to, duration) = opacities(a);
        to.is_some_and(|to| to < 1.0 && from.unwrap_or(1.0) > to)
            && a.start() + duration >= time - 1.5 / FPS
    })
}

fn background(scene: &Scene) -> Option<String> {
    match &scene.background {
        Paint::Solid(color) if scene.background_enabled => Some(color.clone()),
        _ => None,
    }
}

/// A stretch where the frame is bare: times in scene seconds, `cover` the lowest (0 to 1), the
/// layers that covered most just outside it, and `whole` when the shot after is fully in.
pub(crate) struct Gap<'a> {
    start: f64,
    end: f64,
    frames: i64,
    cover: f64,
    before: Option<(&'a Layer, f64)>,
    after: Option<(&'a Layer, f64)>,
    whole: f64,
    background: Option<String>,
    edge: Option<&'static str>,
}

struct Open<'a> {
    first: i64,
    cover: f64,
    before: Option<&'a Layer>,
    edge: Option<&'static str>,
}

fn strongest<'a>(shown: &[Shown<'a>]) -> Option<&'a Layer> {
    let mut best: (f64, Option<&Layer>) = (0.0, None);
    for entry in shown {
        if entry.opacity * entry.share > best.0 {
            best = (entry.opacity * entry.share, Some(entry.layer));
        }
    }
    best.1
}

/// The stretches where the frame is bare, the scene's first and last stretch included.
pub(crate) fn bare_gaps(scene: &Scene) -> Vec<Gap<'_>> {
    let found = candidates(scene);
    if found.is_empty() || !over(scene.duration, 0.0) {
        return Vec::new();
    }
    let entries: Vec<&Entry> = found.iter().collect();
    let grid = grid_of(scene);
    let frames = (scene.duration * FPS).round() as i64;
    let eval = Evaluator::default();
    let at = |k: i64| frame_at(&entries, k.min(frames - 1) as f64 / FPS, &grid, &eval);
    let is_whole = |shown: &[Shown]| shown.iter().any(|s| s.opacity >= WHOLE && s.share >= WIDE);
    let mut gaps = Vec::new();
    let mut previous: Option<(Vec<Shown>, bool)> = None;
    let mut open: Option<Open> = None;
    for k in 0..=frames {
        let (cover, shown) = at(k);
        let bare = cover < HALF;
        let after_close = |open: &Open| card_in(scene, open.first, k, open.edge);
        if k == 0 && bare {
            open = Some(Open {
                first: 0,
                cover,
                before: None,
                edge: Some("start"),
            });
        } else if bare && open.is_none() && previous.as_ref().is_some_and(|p| !p.1) {
            open = Some(Open {
                first: k,
                cover,
                before: previous.as_ref().and_then(|p| strongest(&p.0)),
                edge: None,
            });
        } else if bare && let Some(open) = open.as_mut() {
            open.cover = open.cover.min(cover);
        } else if !bare
            && (open.as_ref().is_some_and(after_close)
                || (open.as_ref().is_some_and(|o| o.edge == Some("start"))
                    && fades_in(strongest(&shown), 0.0)))
        {
            open = None;
        } else if !bare && let Some(gap) = open.take() {
            let mut whole = k;
            while whole < frames
                && ((whole - k) as f64) < LOOK_AHEAD * FPS
                && !is_whole(&at(whole).1)
            {
                whole += 1;
            }
            gaps.push(Gap {
                start: round_to(gap.first as f64 / FPS, 3),
                end: round_to(k as f64 / FPS, 3),
                frames: k - gap.first,
                cover: round_to(gap.cover, 3),
                before: gap
                    .before
                    .map(|layer| (layer, round_to((gap.first - 1) as f64 / FPS, 3))),
                after: strongest(&shown).map(|layer| (layer, round_to(k as f64 / FPS, 3))),
                whole: round_to(whole.min(frames) as f64 / FPS, 3),
                background: background(scene),
                edge: gap.edge,
            });
        }
        previous = Some((shown, bare));
    }
    // Still bare at the last frame: the scene's last stretch, unless its last picture fades out
    // into it or words come on in it.
    if let Some(gap) = open.filter(|o| o.edge.is_none())
        && let Some(before) = gap.before
        && !fades_out(before, gap.first as f64 / FPS)
        && !card_in(scene, gap.first, frames, Some("end"))
    {
        gaps.push(Gap {
            start: round_to(gap.first as f64 / FPS, 3),
            end: round_to(frames as f64 / FPS, 3),
            frames: frames - gap.first,
            cover: round_to(gap.cover, 3),
            before: Some((before, round_to((gap.first - 1) as f64 / FPS, 3))),
            after: None,
            whole: round_to(frames as f64 / FPS, 3),
            background: background(scene),
            edge: Some("end"),
        });
    }
    gaps
}

/// (layer, animation id, start) of a call that closes a gap.
type Call<'a> = Option<(&'a Layer, String, f64)>;

struct Closes<'a> {
    extend: Call<'a>,
    full: Option<(&'a Layer, String)>,
    earlier: Call<'a>,
    shorten: f64,
}

/// The calls that close `gap` (closeGap): the shot before stays until the shot after is whole,
/// or the shot after starts at full opacity; at the edges the last picture stays to the end (or
/// the scene ends there) and the first picture's Show moves to the first frame.
fn close_gap<'a>(gap: &Gap<'a>) -> Closes<'a> {
    let frame = 1.5 / FPS;
    let mut closes = Closes {
        extend: None,
        full: None,
        earlier: None,
        shorten: gap.start,
    };
    let hide_of = |layer: &Layer| {
        flat(layer)
            .into_iter()
            .find(|a| matches!(a, Animation::Hide(_)) && (a.start() - gap.start).abs() <= frame)
    };
    match gap.edge {
        Some("end") => {
            if let Some((layer, _)) = gap.before
                && let Some(hide) = hide_of(layer)
            {
                closes.shorten = hide.start();
                closes.extend = Some((layer, hide.id().to_string(), gap.end));
            }
        }
        Some(_) => {
            if let Some((layer, _)) = gap.after {
                closes.earlier = flat(layer)
                    .into_iter()
                    .rev()
                    .find(|a| {
                        matches!(a, Animation::Show(_))
                            && a.start() > 0.0
                            && a.start() <= gap.end + frame
                    })
                    .map(|show| (layer, show.id().to_string(), 0.0));
            }
        }
        None => {
            if let Some((layer, _)) = gap.before
                && let Some(hide) = hide_of(layer)
            {
                closes.extend = Some((layer, hide.id().to_string(), gap.whole));
            }
            if let (Some((after, _)), Some((_, before_time))) = (gap.after, gap.before) {
                let own = flat(after);
                let found = own.iter().find(|a| {
                    let (from, to, _) = opacities(a);
                    from.is_some_and(|f| f < 1.0)
                        && to == Some(1.0)
                        && (a.start() - gap.start).abs() <= LOOK_AHEAD
                });
                if let Some(fade) = found {
                    let rest: Vec<Animation> = own
                        .iter()
                        .filter(|a| a.id() != fade.id())
                        .cloned()
                        .collect();
                    if !kino_anim::visible_by_operations(&rest, before_time) {
                        closes.full = Some((after, fade.id().to_string()));
                    }
                }
            }
        }
    }
    closes
}

/// Brightness (0 to 255, Rec. 709) of a `#rrggbb` color.
fn brightness(hex: &str) -> Option<i64> {
    let digits = hex.strip_prefix('#')?.get(..6)?;
    let value = i64::from_str_radix(digits, 16).ok()?;
    Some(
        (0.2126 * (value >> 16) as f64
            + 0.7152 * ((value >> 8) & 255) as f64
            + 0.0722 * (value & 255) as f64)
            .round() as i64,
    )
}

/// A shot's brightness beside a gap: a rectangle's fill, a video's or image's picture at `time`
/// (`measure`, shot_brightness), else none.
fn lit(layer: &Layer, time: f64, measure: &dyn Fn(&Layer, f64) -> Option<i64>) -> Option<i64> {
    match (&layer.layer_type, &layer.fill) {
        (LayerType::Rectangle, Paint::Solid(color)) => brightness(color),
        (LayerType::Rectangle, _) => None,
        (LayerType::Video | LayerType::Image, _) => measure(layer, time),
        _ => None,
    }
}

/// The width of the small frame a shot's brightness is read from (shot-color.mjs WIDTH).
const SHOT_FRAME_WIDTH: u32 = 48;
/// The longest side, in pixels, of a video a small frame is decoded from (DECODE_MOST): a larger
/// file (4K) is never decoded here.
const DECODE_MOST: f64 = 1920.0;

/// The brightness (0 to 255, Rec. 709) of a video's or image's picture at scene time `time`, as
/// the original's boxColor over the whole frame: the mean color, rounded per channel, of the
/// pixels at least half opaque of one small frame of its file (48 px wide, the file's shape, read
/// through the renderer's own media source at the layer's source time), over the part of the
/// layer's box inside the scene. The picture is taken as drawn across the layer's own box (a cover
/// crop's trim is not mapped, as there). `None` for a video over 1920 px on its long side (its
/// saved size), a file that will not read, or a box outside the scene.
pub(crate) fn shot_brightness(
    media: &StageMedia,
    library: &MediaLibrary,
    scene: &Scene,
    layer: &Layer,
    time: f64,
) -> Option<i64> {
    let video = layer.layer_type == LayerType::Video;
    let id = parse_media_source(&layer.src)?.id;
    let record = library.read_record(&id).ok().flatten();
    let saved = record.as_ref().and_then(|record| {
        let number = |key: &str| record.extra.get(key).and_then(serde_json::Value::as_f64);
        Some((number("width")?, number("height")?)).filter(|(w, h)| *w > 0.0 && *h > 0.0)
    });
    if video && saved.is_some_and(|(w, h)| w.max(h) > DECODE_MOST) {
        return None;
    }
    let width = (layer.width * layer.scale_x).abs();
    let height = (layer.height * layer.scale_y).abs();
    if !(width > 0.0 && height > 0.0) {
        return None;
    }
    let (file_w, file_h) = saved.unwrap_or((width, height));
    let rows_wanted = ((f64::from(SHOT_FRAME_WIDTH) * file_h / file_w).round() as u32).max(1);
    let frame = if video {
        let at = kino_anim::playback::media_frame_state(layer, time)
            .source_time
            .max(0.0);
        media.video_frame(&layer.id, &layer.src, at, SHOT_FRAME_WIDTH, rows_wanted)
    } else {
        media.image_frame(&layer.id, &layer.src, 0.0, SHOT_FRAME_WIDTH, rows_wanted)
    }?;
    let (columns, rows) = (frame.width as usize, frame.height as usize);
    if columns == 0 || rows == 0 || frame.rgba.len() < columns * rows * 4 {
        return None;
    }
    let clamp = |value: f64| value.clamp(0.0, 1.0);
    let (left, right) = (
        clamp(-layer.x / width),
        clamp((scene.width - layer.x) / width),
    );
    let (top, bottom) = (
        clamp(-layer.y / height),
        clamp((scene.height - layer.y) / height),
    );
    if right <= left || bottom <= top {
        return None;
    }
    let mut sum = [0.0f64; 3];
    let mut count = 0usize;
    let row_end = ((bottom * rows as f64).ceil() as usize).min(rows);
    let column_end = ((right * columns as f64).ceil() as usize).min(columns);
    for row in (top * rows as f64).floor() as usize..row_end {
        for column in (left * columns as f64).floor() as usize..column_end {
            let at = (row * columns + column) * 4;
            let alpha = frame.rgba[at + 3];
            if alpha < 128 {
                continue;
            }
            for (channel, total) in sum.iter_mut().enumerate() {
                let value = f64::from(frame.rgba[at + channel]);
                *total += if frame.premultiplied && alpha < 255 {
                    (value * 255.0 / f64::from(alpha)).min(255.0)
                } else {
                    value
                };
            }
            count += 1;
        }
    }
    if count == 0 {
        return None;
    }
    let hex = format!(
        "#{:02x}{:02x}{:02x}",
        (sum[0] / count as f64).round() as u8,
        (sum[1] / count as f64).round() as u8,
        (sum[2] / count as f64).round() as u8
    );
    brightness(&hex)
}

/// check's `bare background` lines (bareGapLines): the scene's first and last stretch first, at
/// most two, then a count of the rest. `measure` reads a video's or image's brightness beside a
/// gap (shot_brightness); only the shots of the lines written are measured.
pub(crate) fn bare_gap_lines(
    scene: &Scene,
    codes: &AgentCodes,
    measure: &dyn Fn(&Layer, f64) -> Option<i64>,
) -> Vec<String> {
    let mut gaps = bare_gaps(scene);
    gaps.sort_by_key(|gap| gap.edge.is_none());
    let mut lines = Vec::new();
    let name = |layer: &Layer| ref_name(&layer.id, codes);
    let shot = |layer: &Layer, time: f64| match lit(layer, time, measure) {
        Some(value) => format!("{} (brightness {value})", name(layer)),
        None => name(layer),
    };
    for gap in gaps.iter().take(BARE_LINES) {
        let background = match &gap.background {
            Some(color) => format!(
                "the scene background {color} (brightness {})",
                brightness(color).map_or("?".to_string(), |v| v.to_string())
            ),
            None => "the scene's background".to_string(),
        };
        let closes = close_gap(gap);
        let frames = format!(
            "{} {}",
            gap.frames,
            if gap.frames == 1 { "frame" } else { "frames" }
        );
        let cover = (gap.cover * 100.0).round();
        let measured = "30 fps, measured on the layers' own animations";
        match gap.edge {
            Some("end") => {
                let Some((before, before_at)) = gap.before else {
                    continue;
                };
                let mut calls = Vec::new();
                if let Some((layer, animation, start)) = &closes.extend {
                    calls.push(format!(
                        "{{op:\"update_animation\", animation:\"{}\", properties:{{start:{start}}}}} keeps {} to the end",
                        ref_name(animation, codes),
                        name(layer)
                    ));
                }
                calls.push(format!(
                    "{{op:\"update_scene\", properties:{{duration:{}}}}} ends the scene where {} does",
                    closes.shorten,
                    name(before)
                ));
                lines.push(format!(
                    "bare background @{}s: {frames} ({}–{} s) at the end of the scene show {background} after {}, cover {cover}% at the lowest ({measured}); close it with {}",
                    sec(gap.start),
                    sec(gap.start),
                    sec(gap.end),
                    shot(before, before_at),
                    calls.join(", or ")
                ));
            }
            Some(_) => {
                let Some((after, after_at)) = gap.after else {
                    continue;
                };
                let close = match &closes.earlier {
                    Some((layer, animation, _)) => format!(
                        "{{op:\"update_animation\", animation:\"{}\", properties:{{start:0}}}} shows {} from the first frame",
                        ref_name(animation, codes),
                        name(layer)
                    ),
                    None => "a picture shown from the first frame, or words on the background"
                        .to_string(),
                };
                lines.push(format!(
                    "bare background @0s: {frames} (0–{} s) at the start of the scene show {background} before {}, cover {cover}% at the lowest ({measured}); close it with {close}",
                    sec(gap.end),
                    shot(after, after_at)
                ));
            }
            None => {
                let (Some((before, before_at)), Some((after, after_at))) = (gap.before, gap.after)
                else {
                    continue;
                };
                let mut calls = Vec::new();
                if let Some((layer, animation, start)) = &closes.extend {
                    calls.push(format!(
                        "{{op:\"update_animation\", animation:\"{}\", properties:{{start:{start}}}}} keeps {} until {} is whole",
                        ref_name(animation, codes),
                        name(layer),
                        name(after)
                    ));
                }
                if let Some((layer, animation)) = &closes.full {
                    calls.push(format!(
                        "{{op:\"delete_animation\", animation:\"{}\"}} starts {} at full opacity",
                        ref_name(animation, codes),
                        name(layer)
                    ));
                }
                let close = if calls.is_empty() {
                    "; extend the shot before or start the next at full opacity".to_string()
                } else {
                    format!("; close it with {}", calls.join(", or "))
                };
                lines.push(format!(
                    "bare background @{}s: {frames} ({}–{} s) show {background} between {} and {}, cover {cover}% at the lowest ({measured}){close}",
                    sec(gap.start),
                    sec(gap.start),
                    sec(gap.end),
                    shot(before, before_at),
                    shot(after, after_at)
                ));
            }
        }
    }
    if gaps.len() > BARE_LINES {
        let more: Vec<String> = gaps
            .iter()
            .skip(BARE_LINES)
            .take(6)
            .map(|gap| format!("{}s", sec(gap.start)))
            .collect();
        lines.push(format!(
            "+{} more bare stretches: {}",
            gaps.len() - BARE_LINES,
            more.join(", ")
        ));
    }
    lines
}

/// The longest stretch (start, end) in which Hide and Show leave `layer` shown.
fn shown_span(layer: &Layer, duration: f64) -> Option<(f64, f64)> {
    if !layer.visible {
        return None;
    }
    let mut best: Option<(f64, f64)> = None;
    let mut from = 0.0_f64;
    let mut ranges = kino_anim::hidden_ranges(&layer.animations, duration);
    ranges.push((duration, duration));
    for (start, end) in ranges {
        if start > from + 1e-6 && best.is_none_or(|(s, e)| start - from > e - s) {
            best = Some((from, start));
        }
        from = from.max(end);
    }
    best
}

const SIDES: [&str; 4] = ["left", "right", "top", "bottom"];

struct Strip<'a> {
    layer: &'a Layer,
    start: f64,
    end: f64,
    /// px per side (left, right, top, bottom); 0 where none shows.
    strips: [f64; 4],
    scale: Option<(f64, f64, f64)>,
    shift: Vec<(&'static str, f64)>,
}

struct Sample {
    strips: [f64; 4],
    bounds: (f64, f64, f64, f64),
    pivot: (f64, f64),
}

/// The full-frame pictures (video, image) that leave a strip of the frame uncovered for their
/// whole shot (bareStrips).
fn bare_strips(scene: &Scene) -> Vec<Strip<'_>> {
    let found = candidates(scene);
    let (w, h) = (scene.width, scene.height);
    if !found
        .iter()
        .any(|e| matches!(e.layer.layer_type, LayerType::Video | LayerType::Image))
        || !over(scene.duration, 0.0)
        || !over(w, 0.0)
        || !over(h, 0.0)
    {
        return Vec::new();
    }
    let eval = Evaluator::default();
    let grid = found
        .iter()
        .any(|e| !e.masks.is_empty())
        .then(|| grid_of(scene));
    let mut results = Vec::new();
    for entry in found
        .iter()
        .filter(|e| matches!(e.layer.layer_type, LayerType::Video | LayerType::Image))
    {
        let Some((start, end)) = shown_span(entry.layer, scene.duration) else {
            continue;
        };
        if (end - start) * FPS < 3.0 {
            continue;
        }
        let others: Vec<&Entry> = found
            .iter()
            .filter(|other| other.layer.id != entry.layer.id)
            .collect();
        let mut samples: Vec<Sample> = Vec::new();
        let mut ok = true;
        for index in 0..SAMPLES {
            let time = start + (end - start - 1.0 / FPS) * index as f64 / (SAMPLES - 1) as f64;
            let mut states = States::new(time, &eval);
            let Some(world) = world_of(entry, &mut states).filter(|w| w.opacity >= 0.5) else {
                ok = false;
                break;
            };
            let [a, b, c, d, e, f] = world.matrix.0;
            let (width, height) = (world.width, world.height);
            if b.abs() > 1e-6
                || c.abs() > 1e-6
                || !over(a.abs(), 0.0)
                || !over(d.abs(), 0.0)
                || !over(width, 0.0)
                || !over(height, 0.0)
            {
                ok = false;
                break;
            }
            let (x0, x1) = (e.min(e + a * width), e.max(e + a * width));
            let (y0, y1) = (f.min(f + d * height), f.max(f + d * height));
            let share = (w.min(x1) - x0.max(0.0)) * (h.min(y1) - y0.max(0.0)) / (w * h);
            if !at_least(share, FILLS) {
                ok = false;
                break;
            }
            if !world.masks.is_empty()
                && let Some(grid) = &grid
                && !at_least(frame_at(&[entry], time, grid, &eval).0, FILLS)
            {
                ok = false;
                break;
            }
            let raw = [
                x0.max(0.0),
                (w - x1).max(0.0),
                y0.max(0.0),
                (h - y1).max(0.0),
            ];
            let probes = [
                (raw[0] / 2.0, h / 2.0),
                (w - raw[1] / 2.0, h / 2.0),
                (w / 2.0, raw[2] / 2.0),
                (w / 2.0, h - raw[3] / 2.0),
            ];
            let mut strips = [0.0; 4];
            for side in 0..4 {
                if raw[side] < STRIP_PX {
                    continue;
                }
                let left: f64 = drawn(&others, time, &[probes[side]], &eval)
                    .iter()
                    .map(|item| {
                        1.0 - item
                            .opacities
                            .as_ref()
                            .map_or(item.opacity, |values| values[0])
                    })
                    .product();
                strips[side] = if 1.0 - left >= HALF { 0.0 } else { raw[side] };
            }
            let (px, py) = pivot_of(width, height, world.anchor);
            let pivot = world.matrix.transform_point(px, py);
            samples.push(Sample {
                strips,
                bounds: (x0, x1, y0, y1),
                pivot: (pivot.x, pivot.y),
            });
        }
        if !ok || samples.is_empty() {
            continue;
        }
        let mut least = [0.0; 4];
        for (side, value) in least.iter_mut().enumerate() {
            *value = samples
                .iter()
                .map(|s| s.strips[side])
                .fold(f64::INFINITY, f64::min);
        }
        let shown: [f64; 4] = least.map(|px| if px >= STRIP_PX { px.round() } else { 0.0 });
        if shown.iter().all(|px| *px == 0.0)
            || (shown[0] > 0.0 && shown[1] > 0.0)
            || (shown[2] > 0.0 && shown[3] > 0.0)
        {
            continue;
        }
        let widest = |s: &Sample| s.strips.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        let best = samples.iter().skip(1).fold(&samples[0], |one, other| {
            if widest(other) < widest(one) {
                other
            } else {
                one
            }
        });
        let (x0, x1, y0, y1) = best.bounds;
        let (px, py) = best.pivot;
        let need = |lo: f64, hi: f64, size: f64, at: f64| {
            let low = if lo > 0.0 {
                if at > lo {
                    at / (at - lo)
                } else {
                    f64::INFINITY
                }
            } else {
                1.0
            };
            let high = if hi < size {
                if hi > at {
                    (size - at) / (hi - at)
                } else {
                    f64::INFINITY
                }
            } else {
                1.0
            };
            1.0_f64.max(low).max(high)
        };
        let factor = need(x0, x1, w, px).max(need(y0, y1, h, py));
        let layer = entry.layer;
        let mut shift = Vec::new();
        if x1 - x0 >= w - 1e-6 {
            if x0 > 0.0 {
                shift.push(("x", round_to(layer.x - x0, 1)));
            } else if x1 < w {
                shift.push(("x", round_to(layer.x + (w - x1), 1)));
            }
        }
        if y1 - y0 >= h - 1e-6 {
            if y0 > 0.0 {
                shift.push(("y", round_to(layer.y - y0, 1)));
            } else if y1 < h {
                shift.push(("y", round_to(layer.y + (h - y1), 1)));
            }
        }
        let movable = (x1 - x0 >= w - 1e-6 || (x0 <= 0.0 && x1 >= w))
            && (y1 - y0 >= h - 1e-6 || (y0 <= 0.0 && y1 >= h));
        let top = entry.parents.is_empty();
        results.push(Strip {
            layer,
            start: round_to(start, 3),
            end: round_to(end, 3),
            strips: shown,
            scale: (top && factor.is_finite() && factor <= 3.0).then(|| {
                (
                    round_to(factor, 2),
                    round_to(layer.scale_x * factor, 3),
                    round_to(layer.scale_y * factor, 3),
                )
            }),
            shift: if top && movable { shift } else { Vec::new() },
        });
    }
    results
}

/// check's `bare strip` lines (bareStripLines): at most two pictures, then a count of the rest.
pub(crate) fn bare_strip_lines(scene: &Scene, codes: &AgentCodes) -> Vec<String> {
    let strips = bare_strips(scene);
    let mut lines: Vec<String> = strips
        .iter()
        .take(STRIP_LINES)
        .map(|entry| {
            let name = ref_name(&entry.layer.id, codes);
            let sides: Vec<String> = SIDES
                .iter()
                .zip(entry.strips)
                .filter(|(_, px)| *px > 0.0)
                .map(|(side, px)| format!("{px} px at the {side}"))
                .collect();
            let mut calls = Vec::new();
            if let Some((factor, sx, sy)) = entry.scale {
                calls.push(format!(
                    "scale it ×{factor} about its pivot: {{op:\"update_layer\", layer:\"{name}\", properties:{{scaleX:{sx}, scaleY:{sy}}}}}"
                ));
            }
            if !entry.shift.is_empty() {
                let fields: Vec<String> = entry
                    .shift
                    .iter()
                    .map(|(key, value)| format!("{key}:{value}"))
                    .collect();
                calls.push(format!(
                    "or move it: {{op:\"update_layer\", layer:\"{name}\", properties:{{{}}}}}",
                    fields.join(", ")
                ));
            }
            format!(
                "bare strip: {name} leaves {} of the frame uncovered for its whole shot ({}–{} s; nothing else covers it, 5 samples){}",
                sides.join(", "),
                sec(entry.start),
                sec(entry.end),
                if calls.is_empty() {
                    String::new()
                } else {
                    format!("; {}", calls.join(" "))
                }
            )
        })
        .collect();
    if strips.len() > STRIP_LINES {
        let more: Vec<String> = strips
            .iter()
            .skip(STRIP_LINES)
            .take(6)
            .map(|entry| ref_name(&entry.layer.id, codes))
            .collect();
        lines.push(format!(
            "+{} more pictures with a bare strip: {}",
            strips.len() - STRIP_LINES,
            more.join(", ")
        ));
    }
    lines
}
