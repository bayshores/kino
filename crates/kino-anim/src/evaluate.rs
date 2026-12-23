//! Core animation evaluator, composed-group flattening, visibility ops, resize anchors,
//! stagger planning, reveal/wipe math, tracked pins, scene background, scene finish,
//! text timing/loops, and audio/speed samplers.
//!
//! Equal-power audio fades are ported from ArtCraft SoundCraft
//! (`soundcraft/crates/model/src/clip.rs`: `FadeShape::gain`, `Fade::gain`), and quintic octave
//! wiggle noise evaluation follows ArtCraft EffectCraft (`effectcraft/crates/expr/src/noise.rs`:
//! `wiggle`, `noise1`), <https://github.com/storytold>, MIT OR Apache-2.0, Copyright (c) the
//! ArtCraft authors (`assets/licenses/artcraft-LICENSE-MIT.txt`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::f64::consts::PI;

use kino_geom::matrix::{Affine2D, LayerTransform, Point, layer_matrix, pivot_of};
use kino_geom::paint::{
    GradientKind as GeomGradKind, GradientPaint as GeomGradPaint, GradientStop as GeomGradStop,
    Paint as GeomPaint, Shadow as GeomShadow, interpolate_paint, interpolate_shadow, mix_hex_color,
    shadow_alpha, transparent_shadow, with_shadow_alpha,
};
use kino_geom::path::{
    MotionPath as GeomMotionPath, MotionPathNode, interpolate_path, motion_path_at,
};
use kino_geom::prng::{Mulberry32, behavior_hash_u32};
use kino_geom::surface::lay_on_surface;
use kino_geom::tilt::{DEFAULT_PERSPECTIVE, TiltState};
use kino_schema::{
    Animation, AnimationFillMode, AnimationKey, BoxStyleKind, CameraSpec, EasingSpec,
    EffectAnimation, KeepStill, Layer, LayerType, MAX_TIME, MaskMode, Paint, ResizeAnchor,
    ScatterSpec, Scene, SceneFinish, ShadowChannel, StandSpec, TextLoop, TextResize,
    TextStyleRange, TextUnit, TextUnitOrder, TimedAnimation, VARIABLE_FONT_AXIS_CHANNELS,
    create_layer_with_id, variable_font_axis_bounds, variable_font_axis_tag,
};
use kino_text::{
    FontRegistry, RangeMode, RangeShape, SweepValue, TextRangeSelector, interpolate_axes,
    layout_text, resize_text_box, text_range_progress as text_crate_range_progress,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::AnimError;
use crate::behavior::{
    behavior_jumps, behavior_offset, behavior_time, has_offsets, overshoot_offset,
};
use crate::easing::{easing_at_or_linear, solve_spring, spring_progress};
use crate::playback::{
    MAX_MEDIA_SPEED, MAX_VOLUME, layer_to_text_style, media_shown, resolve_playback, resolve_sound,
};
use crate::presets::{discrete_progress, preset_values};

/// Maximum nesting depth for `composed` animation groups.
pub const MAX_ANIMATION_GROUP_DEPTH: usize = 8;
/// Tolerance for Hide/Show visibility boundaries.
pub const VISIBILITY_TIME_TOLERANCE: f64 = 1e-3;
/// Where an evaluated layer says which step its stepped moves are on.
pub(crate) const STEPS_AT: &str = "_stepsAt";
/// Low-pass filter constants.
pub const LOWPASS_MIN: f64 = 20.0;
pub const LOWPASS_OPEN: f64 = 20_000.0;
/// High-pass filter constants.
pub const HIGHPASS_MIN: f64 = 20.0;
pub const HIGHPASS_MAX: f64 = 20_000.0;
pub const HIGHPASS_OPEN: f64 = HIGHPASS_MIN;
/// Synthetic owner ID for scene background animations.
pub const BACKGROUND_OWNER_ID: &str = "#scene-background";
/// Pin tracking confidence threshold.
pub const LOW_CONFIDENCE: f64 = 0.5;
pub const MAX_PIN_SAMPLES: usize = 3_600;
pub const MAX_TRACKS: usize = 32;
/// Default text loop ramp in seconds.
pub const TEXT_LOOP_RAMP: f64 = 0.3;

const END_TIME: f64 = 1.0 / 60.0;
const TRANSFORM_KEYS: [&str; 5] = ["rotation", "scaleX", "scaleY", "skewX", "skewY"];
const ALL_SHADOW_CHANNELS: [ShadowChannel; 5] = [
    ShadowChannel::Color,
    ShadowChannel::Opacity,
    ShadowChannel::X,
    ShadowChannel::Y,
    ShadowChannel::Blur,
];

// ---- Animation tree flattening & enabled filtering ----

/// One entry produced by `animation_tree_entries`.
#[derive(Debug, Clone)]
pub struct AnimationTreeEntry {
    pub animation: Animation,
    pub stored: Animation,
    pub offset: f64,
    pub parents: Vec<String>,
}

fn with_absolute_start_and_enabled(anim: &Animation, offset: f64, on: bool) -> Animation {
    let mut copy = anim.clone();
    match &mut copy {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            t.start += offset;
            if !on {
                t.enabled = Some(false);
            }
        }
        Animation::Hide(v) | Animation::Show(v) => {
            v.start += offset;
            if !on {
                v.enabled = Some(false);
            }
        }
        Animation::ChangeText(c) => {
            c.start += offset;
            if !on {
                c.enabled = Some(false);
            }
        }
        Animation::Counter(c) => {
            c.start += offset;
            if !on {
                c.enabled = Some(false);
            }
        }
        Animation::Composed(c) => {
            c.start += offset;
            if !on {
                c.enabled = Some(false);
            }
        }
        Animation::Effect(e) => {
            e.start += offset;
            if !on {
                e.enabled = Some(false);
            }
        }
    }
    copy
}

/// Flattens composed animation groups up to `MAX_ANIMATION_GROUP_DEPTH` (8) levels deep.
pub fn animation_tree_entries(
    animations: &[Animation],
    enabled_only: bool,
    include_groups: bool,
) -> Result<Vec<AnimationTreeEntry>, AnimError> {
    let mut entries = Vec::new();
    fn visit(
        list: &[Animation],
        offset: f64,
        parents: &[String],
        enabled: bool,
        enabled_only: bool,
        include_groups: bool,
        entries: &mut Vec<AnimationTreeEntry>,
    ) -> Result<(), AnimError> {
        if parents.len() > MAX_ANIMATION_GROUP_DEPTH {
            return Err(AnimError::InvalidParameter(
                "Animation group nesting exceeds 8 levels.".to_string(),
            ));
        }
        for stored in list {
            let on = enabled && stored.is_enabled();
            if enabled_only && !on {
                continue;
            }
            let animation = if offset == 0.0 && on == stored.is_enabled() {
                stored.clone()
            } else {
                with_absolute_start_and_enabled(stored, offset, on)
            };
            let is_composed = matches!(stored, Animation::Composed(_));
            if include_groups || !is_composed {
                entries.push(AnimationTreeEntry {
                    animation,
                    stored: stored.clone(),
                    offset,
                    parents: parents.to_vec(),
                });
            }
            if let Animation::Composed(c) = stored {
                let mut next_parents = parents.to_vec();
                next_parents.push(c.id.clone());
                visit(
                    &c.animations,
                    offset + c.start,
                    &next_parents,
                    on,
                    enabled_only,
                    include_groups,
                    entries,
                )?;
            }
        }
        Ok(())
    }
    visit(
        animations,
        0.0,
        &[],
        true,
        enabled_only,
        include_groups,
        &mut entries,
    )?;
    Ok(entries)
}

/// A leaf animation where it is stored, with its scene time and whether it and its groups are on.
#[derive(Clone, Copy)]
struct Leaf<'a> {
    stored: &'a Animation,
    offset: f64,
    on: bool,
}

impl Leaf<'_> {
    fn start(&self) -> f64 {
        self.stored.start() + self.offset
    }
}

/// The leaves of `list` in stored order, nothing copied: a film asks for them at every frame.
fn leaves_of<'a>(
    list: &'a [Animation],
    enabled_only: bool,
    (offset, enabled, depth): (f64, bool, usize),
    leaves: &mut Vec<Leaf<'a>>,
) -> Result<(), AnimError> {
    if depth > MAX_ANIMATION_GROUP_DEPTH {
        return Err(AnimError::InvalidParameter(
            "Animation group nesting exceeds 8 levels.".to_string(),
        ));
    }
    for stored in list {
        let on = enabled && stored.is_enabled();
        if enabled_only && !on {
            continue;
        }
        if let Animation::Composed(group) = stored {
            let inside = (offset + group.start, on, depth + 1);
            leaves_of(&group.animations, enabled_only, inside, leaves)?;
        } else {
            leaves.push(Leaf { stored, offset, on });
        }
    }
    Ok(())
}

/// Returns leaf animations at absolute scene times (flattening `composed` groups).
pub fn flatten_animations(
    animations: &[Animation],
    enabled_only: bool,
) -> Result<Vec<Animation>, AnimError> {
    let mut leaves = Vec::new();
    leaves_of(animations, enabled_only, (0.0, true, 0), &mut leaves)?;
    let copies = leaves.iter().map(|leaf| {
        if leaf.offset == 0.0 && leaf.on == leaf.stored.is_enabled() {
            leaf.stored.clone()
        } else {
            with_absolute_start_and_enabled(leaf.stored, leaf.offset, leaf.on)
        }
    });
    Ok(copies.collect())
}

/// Returns `true` unless the operation has `enabled: false`.
pub fn is_animation_enabled(animation: &Animation) -> bool {
    animation.is_enabled()
}

/// Flattened list of enabled animations in stored order.
pub fn enabled_animations(animations: &[Animation]) -> Result<Vec<Animation>, AnimError> {
    flatten_animations(animations, true)
}

// ---- Visibility operations ----

/// One resolved Hide/Show event sorted by `(start, list_index)`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct OrderedVisibilityOp {
    pub is_show: bool,
    pub start: f64,
    pub index: usize,
}

fn kept_start(anim: &Leaf<'_>, by_id: &HashMap<&str, Leaf<'_>>) -> Option<f64> {
    let extra = match anim.stored {
        Animation::Hide(v) | Animation::Show(v) => &v.extra,
        _ => return Some(anim.start()),
    };
    let Some(keeps_id) = extra.get("keeps").and_then(|v| v.as_str()) else {
        return Some(anim.start());
    };
    let hold = by_id.get(keeps_id).copied();
    let until_id = extra.get("until").and_then(|v| v.as_str());
    let move_op = until_id.and_then(|id| by_id.get(id).copied());
    if hold.is_none() && move_op.is_none() {
        return Some(anim.start());
    }
    let hold = hold?;
    if !matches!(hold.stored, Animation::Hide(_)) || !hold.on || !hold.start().is_finite() {
        return None;
    }
    let end = match move_op {
        Some(m) if m.on && m.start().is_finite() => m.start(),
        _ => f64::INFINITY,
    };
    let lead = extra.get("lead").and_then(|v| v.as_f64());
    let since = if end.is_finite() {
        lead.filter(|v| v.is_finite())
            .map(|l| end - l)
            .unwrap_or(0.0)
    } else {
        0.0
    };
    if hold.start() >= since - 1e-6 && hold.start() < end - 1e-6 {
        Some(hold.start())
    } else {
        None
    }
}

/// Enabled Hide/Show operations sorted by `(start, index)`.
pub fn ordered_visibility_operations(animations: &[Animation]) -> Vec<OrderedVisibilityOp> {
    visibility_operations(animations, false).unwrap_or_default()
}

fn visibility_operations(
    animations: &[Animation],
    enabled_only: bool,
) -> Result<Vec<OrderedVisibilityOp>, AnimError> {
    let mut all = Vec::new();
    leaves_of(animations, enabled_only, (0.0, true, 0), &mut all)?;
    let shows = |leaf: &Leaf<'_>| matches!(leaf.stored, Animation::Hide(_) | Animation::Show(_));
    if !all.iter().any(shows) {
        return Ok(Vec::new());
    }
    let by_id: HashMap<&str, Leaf<'_>> = all.iter().map(|a| (a.stored.id(), *a)).collect();
    let mut ops: Vec<OrderedVisibilityOp> = all
        .iter()
        .enumerate()
        .filter(|(_, a)| shows(a) && a.start().is_finite() && a.on)
        .filter_map(|(index, a)| {
            let start = kept_start(a, &by_id)?;
            Some(OrderedVisibilityOp {
                is_show: matches!(a.stored, Animation::Show(_)),
                start,
                index,
            })
        })
        .collect();
    ops.sort_by(|a, b| a.start.total_cmp(&b.start).then(a.index.cmp(&b.index)));
    Ok(ops)
}

/// Returns whether Hide/Show operations leave a layer visible at `time`.
pub fn visible_by_operations(animations: &[Animation], time: f64) -> bool {
    shown_by(&ordered_visibility_operations(animations), time)
}

/// The same with the operations already in order.
pub(crate) fn shown_by(ops: &[OrderedVisibilityOp], time: f64) -> bool {
    if ops.is_empty() {
        return true;
    }
    let mut visible = !ops[0].is_show;
    for op in ops {
        if time + VISIBILITY_TIME_TOLERANCE < op.start {
            break;
        }
        visible = op.is_show;
    }
    visible
}

/// Time intervals `[start, end]` where visibility operations hide the layer.
pub fn hidden_ranges(animations: &[Animation], duration: f64) -> Vec<(f64, f64)> {
    let ops = ordered_visibility_operations(animations);
    if ops.is_empty() || duration.is_nan() || duration <= 0.0 {
        return Vec::new();
    }
    let mut ranges = Vec::new();
    let mut visible = !ops[0].is_show;
    let mut hidden_since = if visible { None } else { Some(0.0) };
    for op in ops {
        let next_visible = op.is_show;
        if next_visible == visible {
            continue;
        }
        let at = op.start.clamp(0.0, duration);
        if next_visible {
            if let Some(since) = hidden_since
                && at > since
            {
                ranges.push((since, at));
            }
            hidden_since = None;
        } else {
            hidden_since = Some(at);
        }
        visible = next_visible;
    }
    if let Some(since) = hidden_since
        && since < duration
    {
        ranges.push((since, duration));
    }
    ranges
}

// ---- Mask visibility & style ----

/// True when a mask layer masks nothing at `time` (eye button off or hidden by Hide/Show).
pub fn mask_switched_off(layer: &Layer, time: f64, design: bool) -> bool {
    if !layer.visible {
        return true;
    }
    if design {
        return false;
    }
    !visible_by_operations(&layer.animations, resolve_playback(layer, time).time)
}

/// Resolved `(invert, mode)` for a mask layer (optionally overridden by its mask group).
pub fn mask_style(mask: &Layer, group: Option<&Layer>) -> (bool, MaskMode) {
    let invert = group
        .and_then(|g| g.mask_invert)
        .or(mask.mask_invert)
        .unwrap_or(false);
    let mode = group
        .and_then(|g| g.mask_mode)
        .or(mask.mask_mode)
        .unwrap_or(MaskMode::Luminance);
    (invert, mode)
}

// ---- Box styles ----

pub fn legacy_box_styles(layer_type: LayerType) -> Vec<BoxStyleKind> {
    layer_type.legacy_box_styles().to_vec()
}

/// Returns a drawing copy of `layer` with any dormant `inactiveBoxStyles` hidden.
pub fn effective_box_style(layer: &Layer) -> Layer {
    if !matches!(
        layer.layer_type,
        LayerType::Group | LayerType::Image | LayerType::Video
    ) {
        return layer.clone();
    }
    let Some(inactive) = &layer.inactive_box_styles else {
        return layer.clone();
    };
    if inactive.is_empty() {
        return layer.clone();
    }
    let mut next = layer.clone();
    if inactive.contains(&BoxStyleKind::Fill) {
        next.fill_enabled = false;
    }
    if inactive.contains(&BoxStyleKind::Stroke) {
        next.stroke_width = 0.0;
    }
    if inactive.contains(&BoxStyleKind::Corners) {
        next.radius = 0.0;
        next.corner_radii = None;
    }
    next.inactive_box_styles = None;
    next
}

fn box_style_keys(kind: BoxStyleKind) -> &'static [&'static str] {
    match kind {
        BoxStyleKind::Fill => &["fill", "fillEnabled"],
        BoxStyleKind::Stroke => &["stroke", "strokeWidth", "strokeAlign"],
        BoxStyleKind::Corners => &["radius", "cornerRadii"],
    }
}

/// Adds `inactiveBoxStyles` activation updates to an edit patch.
pub fn box_style_patch(layer: &Layer, patch: &BTreeMap<String, Value>) -> BTreeMap<String, Value> {
    if !matches!(
        layer.layer_type,
        LayerType::Group | LayerType::Image | LayerType::Video
    ) {
        return patch.clone();
    }
    let Some(inactive) = &layer.inactive_box_styles else {
        return patch.clone();
    };
    if inactive.is_empty() {
        return patch.clone();
    }
    let remaining: Vec<BoxStyleKind> = inactive
        .iter()
        .copied()
        .filter(|&style| !box_style_keys(style).iter().any(|k| patch.contains_key(*k)))
        .collect();
    if remaining.len() == inactive.len() {
        return patch.clone();
    }
    let mut out = patch.clone();
    if inactive.contains(&BoxStyleKind::Corners)
        && patch.contains_key("radius")
        && !patch.contains_key("cornerRadii")
    {
        out.insert("cornerRadii".to_string(), Value::Null);
    }
    out.insert(
        "inactiveBoxStyles".to_string(),
        serde_json::to_value(&remaining).unwrap_or(Value::Array(Vec::new())),
    );
    out
}

/// True when `key` was a v3 dormant box style override on `layer`.
pub fn is_legacy_style_override(layer: &Layer, key: &str) -> bool {
    legacy_box_styles(layer.layer_type)
        .into_iter()
        .any(|style| box_style_keys(style).contains(&key))
        || (layer.layer_type == LayerType::Group && key == "clipContent")
}

// ---- Resize anchors ----

/// Returns `(u, v)` fractions for a `ResizeAnchor`.
pub fn resize_anchor_uv(anchor: ResizeAnchor) -> (f64, f64) {
    match anchor {
        ResizeAnchor::Center => (0.5, 0.5),
        ResizeAnchor::TopLeft => (0.0, 0.0),
        ResizeAnchor::Top => (0.5, 0.0),
        ResizeAnchor::TopRight => (1.0, 0.0),
        ResizeAnchor::Right => (1.0, 0.5),
        ResizeAnchor::BottomRight => (1.0, 1.0),
        ResizeAnchor::Bottom => (0.5, 1.0),
        ResizeAnchor::BottomLeft => (0.0, 1.0),
        ResizeAnchor::Left => (0.0, 0.5),
    }
}

/// Which sides of `layer` a Resize animation may change `(width, height)`.
pub fn resizable_sides(layer: &Layer) -> (bool, bool) {
    if matches!(
        layer.layer_type,
        LayerType::Group | LayerType::Audio | LayerType::Component
    ) {
        return (false, false);
    }
    if layer.layer_type == LayerType::Text {
        return match layer.text_resize {
            TextResize::WidthHeight => (false, false),
            TextResize::Height => (true, false),
            TextResize::Fixed => (true, true),
        };
    }
    (true, true)
}

/// Computes `(dx, dy)` shift keeping `anchor` fixed under a `(dw, dh)` size change.
#[allow(clippy::too_many_arguments)]
pub fn resize_anchor_shift(
    anchor: ResizeAnchor,
    dw: f64,
    dh: f64,
    rotation_deg: f64,
    scale_x: f64,
    scale_y: f64,
    skew_x_deg: f64,
    skew_y_deg: f64,
    pivot_anchor: Option<[f64; 2]>,
) -> (f64, f64) {
    if dw == 0.0 && dh == 0.0 {
        return (0.0, 0.0);
    }
    let (u, v) = resize_anchor_uv(anchor);
    let rotation = rotation_deg * PI / 180.0;
    let shear = (skew_x_deg * PI / 180.0).tan();
    let cos = rotation.cos();
    let sin = rotation.sin();
    let mut a = cos * scale_x;
    let mut b = sin * scale_x;
    let c = cos * scale_x * shear - sin * scale_y;
    let d = sin * scale_x * shear + cos * scale_y;
    let shear_y = (skew_y_deg * PI / 180.0).tan();
    if shear_y != 0.0 {
        a += c * shear_y;
        b += d * shear_y;
    }
    let (pu, pv) = match pivot_anchor {
        Some([ax, ay]) => (ax / 100.0, ay / 100.0),
        None => (0.5, 0.5),
    };
    let px = (u - pu) * dw;
    let py = (v - pv) * dh;
    (-pu * dw - (a * px + c * py), -pv * dh - (b * px + d * py))
}

// ---- Reveal & Wipe ----

fn default_reveal_progress() -> f64 {
    1.0
}

fn default_reveal_direction() -> String {
    "up".to_string()
}

/// Normalized reveal/wipe parameters.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RevealState {
    #[serde(default = "default_reveal_progress")]
    pub progress: f64,
    #[serde(default = "default_reveal_direction")]
    pub direction: String,
    #[serde(default)]
    pub softness: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shape: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub angle: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center_x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub center_y: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_color: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub edge_width: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub invert: Option<bool>,
}

impl Default for RevealState {
    fn default() -> Self {
        Self {
            progress: 1.0,
            direction: "up".to_string(),
            softness: 0.0,
            shape: None,
            angle: None,
            center_x: None,
            center_y: None,
            edge_color: None,
            edge_width: None,
            invert: None,
        }
    }
}

impl RevealState {
    pub fn is_general(&self) -> bool {
        self.shape.is_some()
            || self.angle.is_some()
            || self.center_x.is_some()
            || self.center_y.is_some()
            || self.edge_color.is_some()
            || self.edge_width.is_some()
            || self.invert.is_some()
    }
}

/// Fully filled wipe geometry settings.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WipeSettings {
    pub shape: String,
    pub angle: f64,
    pub center_x: f64,
    pub center_y: f64,
    pub edge_color: String,
    pub edge_width: f64,
    pub invert: bool,
}

pub fn wipe_settings(reveal: &RevealState) -> WipeSettings {
    let shape = reveal.shape.clone().unwrap_or_else(|| "linear".to_string());
    let dir_angle = match reveal.direction.as_str() {
        "right" => 0.0,
        "down" => 90.0,
        "left" => 180.0,
        _ => 270.0,
    };
    let angle = reveal
        .angle
        .unwrap_or_else(|| if shape == "clock" { -90.0 } else { dir_angle });
    WipeSettings {
        shape,
        angle,
        center_x: reveal.center_x.unwrap_or(0.5),
        center_y: reveal.center_y.unwrap_or(0.5),
        edge_color: reveal
            .edge_color
            .clone()
            .unwrap_or_else(|| "#FFFFFF".to_string()),
        edge_width: reveal.edge_width.unwrap_or(0.0),
        invert: reveal.invert.unwrap_or(false),
    }
}

/// Evaluated wipe field over a `width x height` box.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WipeField {
    pub settings: WipeSettings,
    pub w: f64,
    pub h: f64,
    pub u: [f64; 2],
    pub m0: f64,
    pub cx: f64,
    pub cy: f64,
    pub k: f64,
    pub reach: f64,
    pub length: f64,
}

pub fn wipe_field(width: f64, height: f64, reveal: &RevealState) -> WipeField {
    let s = wipe_settings(reveal);
    let w = width.max(1e-6);
    let h = height.max(1e-6);
    let cx = s.center_x * w;
    let cy = s.center_y * h;
    let corners = [[0.0, 0.0], [w, 0.0], [0.0, h], [w, h]];
    if s.shape == "linear" {
        let radians = s.angle * PI / 180.0;
        let u = [radians.cos(), radians.sin()];
        let along: Vec<f64> = corners.iter().map(|[x, y]| x * u[0] + y * u[1]).collect();
        let m0 = along.iter().copied().fold(f64::INFINITY, f64::min);
        let m1 = along.iter().copied().fold(f64::NEG_INFINITY, f64::max);
        return WipeField {
            settings: s,
            w,
            h,
            u,
            m0,
            cx,
            cy,
            k: 1.0,
            reach: 1.0,
            length: (m1 - m0).max(1e-6),
        };
    }
    if s.shape == "radial" {
        let k = corners
            .iter()
            .map(|[x, y]| ((x - cx) / w).hypot((y - cy) / h))
            .fold(1e-6_f64, f64::max);
        return WipeField {
            settings: s,
            w,
            h,
            u: [1.0, 0.0],
            m0: 0.0,
            cx,
            cy,
            k,
            reach: k * w.max(h),
            length: k * w.max(h),
        };
    }
    if s.shape == "diamond" {
        let reach = corners
            .iter()
            .map(|[x, y]| (x - cx).abs() + (y - cy).abs())
            .fold(1e-6_f64, f64::max);
        return WipeField {
            settings: s,
            w,
            h,
            u: [1.0, 0.0],
            m0: 0.0,
            cx,
            cy,
            k: 1.0,
            reach,
            length: reach,
        };
    }
    if s.shape == "barn" {
        let radians = s.angle * PI / 180.0;
        let u = [radians.cos(), radians.sin()];
        let reach = corners
            .iter()
            .map(|[x, y]| ((x - cx) * u[0] + (y - cy) * u[1]).abs())
            .fold(1e-6_f64, f64::max);
        return WipeField {
            settings: s,
            w,
            h,
            u,
            m0: 0.0,
            cx,
            cy,
            k: 1.0,
            reach,
            length: reach,
        };
    }
    let reach = corners
        .iter()
        .map(|[x, y]| (x - cx).hypot(y - cy))
        .fold(1e-6_f64, f64::max);
    let length = if s.shape == "clock" { 360.0 } else { reach };
    WipeField {
        settings: s,
        w,
        h,
        u: [1.0, 0.0],
        m0: 0.0,
        cx,
        cy,
        k: 1.0,
        reach,
        length,
    }
}

/// Evaluates wipe field scalar `f` at `(x, y)` inside the box.
pub fn wipe_field_at(field: &WipeField, x: f64, y: f64) -> f64 {
    match field.settings.shape.as_str() {
        "linear" => (x * field.u[0] + y * field.u[1] - field.m0) / field.length,
        "radial" => ((x - field.cx) / field.w).hypot((y - field.cy) / field.h) / field.k,
        "iris" | "circle" => (x - field.cx).hypot(y - field.cy) / field.reach,
        "diamond" => ((x - field.cx).abs() + (y - field.cy).abs()) / field.reach,
        "barn" => ((x - field.cx) * field.u[0] + (y - field.cy) * field.u[1]).abs() / field.reach,
        _ => {
            let turn =
                ((y - field.cy).atan2(x - field.cx) * 180.0 / PI - field.settings.angle) / 360.0;
            turn - turn.floor()
        }
    }
}

/// Wipe edge coordinates in field units (`feather`, `band`, `front`, `picture`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WipeEdges {
    pub feather: f64,
    pub band: f64,
    pub front: f64,
    pub picture: f64,
}

pub fn wipe_edges(field: &WipeField, progress: f64, softness: f64) -> WipeEdges {
    let feather = softness / 100.0;
    let band = field.settings.edge_width / field.length;
    let front = progress * (1.0 + feather + band);
    let picture = if band > 0.0 {
        front - band - feather
    } else {
        front
    };
    WipeEdges {
        feather,
        band,
        front,
        picture,
    }
}

pub fn normalize_reveal_value(value: Option<&Value>) -> RevealState {
    match value {
        None | Some(Value::Null) => RevealState::default(),
        Some(v) => serde_json::from_value(v.clone()).unwrap_or_default(),
    }
}

pub fn interpolate_reveal(from: &RevealState, to: &RevealState, progress: f64) -> RevealState {
    let amount = progress.clamp(0.0, 1.0);
    let mut out = RevealState {
        progress: from.progress + (to.progress - from.progress) * amount,
        direction: if amount >= 1.0 {
            to.direction.clone()
        } else {
            from.direction.clone()
        },
        softness: from.softness + (to.softness - from.softness) * amount,
        ..Default::default()
    };
    if !from.is_general() && !to.is_general() {
        return out;
    }
    let a = wipe_settings(from);
    let b = wipe_settings(to);
    if from.shape.is_some() || to.shape.is_some() {
        out.shape = Some(if amount >= 1.0 { b.shape } else { a.shape });
    }
    if from.angle.is_some() || to.angle.is_some() {
        out.angle = Some(a.angle + (b.angle - a.angle) * amount);
    }
    if from.center_x.is_some() || to.center_x.is_some() {
        out.center_x = Some(a.center_x + (b.center_x - a.center_x) * amount);
    }
    if from.center_y.is_some() || to.center_y.is_some() {
        out.center_y = Some(a.center_y + (b.center_y - a.center_y) * amount);
    }
    if from.edge_color.is_some() || to.edge_color.is_some() {
        out.edge_color = Some(if amount >= 1.0 {
            b.edge_color
        } else {
            a.edge_color
        });
    }
    if from.edge_width.is_some() || to.edge_width.is_some() {
        out.edge_width = Some(a.edge_width + (b.edge_width - a.edge_width) * amount);
    }
    if from.invert.is_some() || to.invert.is_some() {
        out.invert = Some(if amount >= 1.0 { b.invert } else { a.invert });
    }
    out
}

// ---- Tracked pins ----

/// Replaces frames below `LOW_CONFIDENCE` with the last good position.
pub fn hold_low_frames(samples: &[[f64; 6]]) -> Vec<[f64; 6]> {
    if samples.is_empty() {
        return Vec::new();
    }
    let first_good = samples
        .iter()
        .find(|s| s[5] >= LOW_CONFIDENCE)
        .copied()
        .unwrap_or(samples[0]);
    let mut last = first_good;
    samples
        .iter()
        .map(|&s| {
            if s[5] >= LOW_CONFIDENCE {
                last = s;
                s
            } else {
                [s[0], last[1], last[2], last[3], last[4], s[5]]
            }
        })
        .collect()
}

/// Samples `[cx, cy, w, h]` along a pin path at scene time `t`.
pub fn path_at(path: &[[f64; 6]], t: f64) -> Option<[f64; 4]> {
    if path.is_empty() {
        return None;
    }
    if t <= path[0][0] {
        return Some([path[0][1], path[0][2], path[0][3], path[0][4]]);
    }
    let last = path[path.len() - 1];
    if t >= last[0] {
        return Some([last[1], last[2], last[3], last[4]]);
    }
    let mut low = 0usize;
    let mut high = path.len() - 1;
    while high - low > 1 {
        let middle = (low + high) >> 1;
        if path[middle][0] <= t {
            low = middle;
        } else {
            high = middle;
        }
    }
    let a = path[low];
    let b = path[high];
    let share = if b[0] > a[0] {
        (t - a[0]) / (b[0] - a[0])
    } else {
        0.0
    };
    Some([
        a[1] + (b[1] - a[1]) * share,
        a[2] + (b[2] - a[2]) * share,
        a[3] + (b[3] - a[3]) * share,
        a[4] + (b[4] - a[4]) * share,
    ])
}

/// Applies a tracked pin's translation and optional scale to `evaluated`.
pub fn apply_pin(evaluated: &mut Layer, saved_layer: &Layer, t: f64) {
    let Some(pin) = &saved_layer.pin else {
        return;
    };
    let Some(at) = path_at(&pin.path, t) else {
        return;
    };
    let [dx, dy] = pin.offset;
    if let Some(rows) = &pin.surface {
        lay_on_pinned_surface(evaluated, saved_layer, rows, t);
        return;
    }
    evaluated.x += at[0] + dx - (saved_layer.x + saved_layer.width / 2.0);
    evaluated.y += at[1] + dy - (saved_layer.y + saved_layer.height / 2.0);
    if pin.scale
        && let Some([bw, bh]) = pin.base
        && bw > 0.0
        && bh > 0.0
    {
        let grow = ((at[2] / bw) * (at[3] / bh)).sqrt();
        if grow.is_finite() && grow > 0.0 {
            evaluated.scale_x *= grow;
            evaluated.scale_y *= grow;
        }
    }
}

/// Lays the layer on the surface its pin follows: its middle on the surface's middle plus the
/// pin's offset and however far its own moves took it. Out of sight behind the eye it is hidden.
fn lay_on_pinned_surface(evaluated: &mut Layer, saved_layer: &Layer, rows: &[[f64; 8]], t: f64) {
    let Some(pin) = &saved_layer.pin else {
        return;
    };
    let Some(surface) = surface_at(&pin.path, rows, t) else {
        return;
    };
    if let Some([w, h]) = pin.fill {
        evaluated.scale_x *= w / saved_layer.width.max(1.0);
        evaluated.scale_y *= h / saved_layer.height.max(1.0);
    }
    let own = TiltState {
        rotate_x: evaluated.rotate_x.unwrap_or(0.0),
        rotate_y: evaluated.rotate_y.unwrap_or(0.0),
        perspective: evaluated.perspective.unwrap_or(DEFAULT_PERSPECTIVE),
    };
    let on_page = LayerTransform {
        x: evaluated.x,
        y: evaluated.y,
        width: evaluated.width,
        height: evaluated.height,
        rotation: evaluated.rotation,
        scale_x: evaluated.scale_x,
        scale_y: evaluated.scale_y,
        skew_x: evaluated.skew_x,
        skew_y: evaluated.skew_y.unwrap_or(0.0),
        anchor: evaluated.anchor,
    };
    let middle = layer_matrix(&on_page).transform_point(on_page.width / 2.0, on_page.height / 2.0);
    let place = (
        middle.x - (saved_layer.x + saved_layer.width / 2.0) + pin.offset[0],
        middle.y - (saved_layer.y + saved_layer.height / 2.0) + pin.offset[1],
    );
    let Some((flat, tilt)) = lay_on_surface(&surface, &on_page, &own, place) else {
        evaluated.visible = false;
        return;
    };
    (evaluated.x, evaluated.y) = (flat.x, flat.y);
    evaluated.rotation = flat.rotation;
    (evaluated.scale_x, evaluated.scale_y) = (flat.scale_x, flat.scale_y);
    (evaluated.skew_x, evaluated.skew_y) = (flat.skew_x, None);
    evaluated.anchor = None;
    evaluated.rotate_x = Some(tilt.rotate_x);
    evaluated.rotate_y = Some(tilt.rotate_y);
    evaluated.perspective = Some(tilt.perspective);
}

/// The surface at `t`, straight between the rows beside it.
fn surface_at(path: &[[f64; 6]], rows: &[[f64; 8]], t: f64) -> Option<[f64; 8]> {
    let after = path.partition_point(|p| p[0] <= t).min(rows.len());
    let (a, b) = (after.saturating_sub(1), after.min(rows.len().max(1) - 1));
    let (from, to) = (rows.get(a)?, rows.get(b)?);
    let long = path.get(b)?[0] - path.get(a)?[0];
    let share = if long > 0.0 {
        ((t - path[a][0]) / long).clamp(0.0, 1.0)
    } else {
        0.0
    };
    Some(std::array::from_fn(|i| from[i] + (to[i] - from[i]) * share))
}

/// Runs of low-confidence samples lasting longer than `seconds`.
pub fn low_runs(path: &[[f64; 6]], seconds: f64) -> Vec<(f64, f64)> {
    let mut runs = Vec::new();
    let mut start: Option<f64> = None;
    let mut prev: f64 = 0.0;
    for s in path {
        if s[5] < LOW_CONFIDENCE {
            if start.is_none() {
                start = Some(s[0]);
            }
            prev = s[0];
            continue;
        }
        if let Some(st) = start.take()
            && prev - st > seconds
        {
            runs.push((st, prev));
        }
    }
    if let Some(st) = start
        && prev - st > seconds
    {
        runs.push((st, prev));
    }
    runs
}

// ---- Text timing, scatter, range selectors, and textLoop ----

fn order_span(order: TextUnitOrder, units: usize) -> usize {
    match order {
        TextUnitOrder::CenterOut | TextUnitOrder::EdgesIn => units.saturating_sub(1) / 2,
        _ => units.saturating_sub(1),
    }
}

fn splitmix64(mut x: u64) -> u64 {
    x = x.wrapping_add(0x9e37_79b9_7f4a_7c15);
    let mut z = x;
    z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
    z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
    z ^ (z >> 31)
}

fn random_order_perm(n: usize, seed: u32) -> Vec<usize> {
    let mut p: Vec<usize> = (0..n).collect();
    let mut s = splitmix64((seed as u64) ^ 0x5eed);
    for i in (1..n).rev() {
        s = splitmix64(s);
        let j = (s % (i as u64 + 1)) as usize;
        p.swap(i, j);
    }
    p
}

fn order_position(anim: &TimedAnimation, index: usize, units: usize) -> f64 {
    let order = anim.order.unwrap_or(TextUnitOrder::Forward);
    match order {
        TextUnitOrder::Reverse => (units.saturating_sub(1).saturating_sub(index)) as f64,
        TextUnitOrder::Random => {
            let perm = random_order_perm(units, anim.order_seed.unwrap_or(1));
            perm[index.min(units.saturating_sub(1))] as f64
        }
        TextUnitOrder::CenterOut | TextUnitOrder::EdgesIn => {
            let far = (index as f64 - (units as f64 - 1.0) / 2.0).abs()
                - if units % 2 == 1 { 0.0 } else { 0.5 };
            if order == TextUnitOrder::CenterOut {
                far
            } else {
                order_span(order, units) as f64 - far
            }
        }
        TextUnitOrder::Forward => index as f64,
    }
}

/// Delay before one text unit.
pub fn unit_delay(anim: &TimedAnimation, index: usize, count: usize) -> f64 {
    if anim.range.is_some() {
        return 0.0;
    }
    if let Some(delays) = &anim.delays
        && !delays.is_empty()
    {
        let idx = index.min(delays.len() - 1);
        return delays[idx].max(0.0);
    }
    let units = count.max(1);
    let stagger = anim.stagger.unwrap_or(0.0).max(0.0);
    if units <= 1 || stagger <= 0.0 {
        return 0.0;
    }
    let order = anim.order.unwrap_or(TextUnitOrder::Forward);
    let span = order_span(order, units);
    if span == 0 {
        return 0.0;
    }
    let position = order_position(anim, index, units);
    let smoothing = anim.smoothing.as_ref();
    let is_linear = match smoothing {
        None => true,
        Some(EasingSpec::Named(s)) if s == "linear" => true,
        _ => false,
    };
    if is_linear {
        return stagger * position;
    }
    let normalized = position / span as f64;
    let eased = easing_at_or_linear(smoothing, normalized, anim.smoothing_intensity);
    eased.clamp(0.0, 1.0) * stagger * span as f64
}

/// Maximum delay before the last unit.
pub fn total_unit_delay(anim: &TimedAnimation, count: usize) -> f64 {
    if anim.range.is_some() {
        return 0.0;
    }
    let units = count.max(1);
    if let Some(delays) = &anim.delays
        && !delays.is_empty()
    {
        return delays
            .iter()
            .take(units)
            .copied()
            .filter(|v| v.is_finite())
            .fold(0.0_f64, f64::max);
    }
    let stagger = anim.stagger.unwrap_or(0.0).max(0.0);
    if units <= 1 || stagger <= 0.0 {
        return 0.0;
    }
    let order = anim.order.unwrap_or(TextUnitOrder::Forward);
    stagger * order_span(order, units) as f64
}

fn unit_noise(seed: i32, index: i32, channel: i32) -> f64 {
    let mut hash = (seed.wrapping_mul(374_761_393))
        .wrapping_add(index.wrapping_add(1).wrapping_mul(668_265_263))
        .wrapping_add((channel + 1).wrapping_mul(362_437)) as u32;
    hash = (hash ^ (hash >> 15)).wrapping_mul(2_246_822_519);
    hash = (hash ^ (hash >> 13)).wrapping_mul(3_266_489_917);
    let out = hash ^ (hash >> 16);
    (out as f64 / 4_294_967_295.0) * 2.0 - 1.0
}

/// Seeded per-unit scatter offsets.
pub fn unit_scatter(scatter: &ScatterSpec, index: usize) -> (f64, f64, f64, f64) {
    let seed = scatter.seed.unwrap_or(1.0).floor() as i64 as i32;
    let idx = index as i32;
    let x = unit_noise(seed, idx, 0) * scatter.x.unwrap_or(0.0).max(0.0);
    let y = unit_noise(seed, idx, 1) * scatter.y.unwrap_or(0.0).max(0.0);
    let rot = unit_noise(seed, idx, 2) * scatter.rotation.unwrap_or(0.0).max(0.0);
    let scale = (1.0 + unit_noise(seed, idx, 3) * scatter.scale.unwrap_or(0.0).max(0.0)).max(0.05);
    (x, y, rot, scale)
}

fn apply_scatter_to_anim(anim: &TimedAnimation, kind: &str, index: usize) -> TimedAnimation {
    let Some(scatter) = &anim.scatter else {
        return anim.clone();
    };
    let mut next = anim.clone();
    let (ox, oy, orot, oscale) = unit_scatter(scatter, index);
    let target = if kind == "out" {
        &mut next.to
    } else {
        &mut next.from
    };
    for (k, delta) in [("x", ox), ("y", oy), ("rotation", orot)] {
        if let Some(v) = target.get(k).and_then(|v| v.as_f64()) {
            target.insert(k.to_string(), json!(v + delta));
        }
    }
    for k in ["scaleX", "scaleY"] {
        if let Some(v) = target.get(k).and_then(|v| v.as_f64()) {
            target.insert(k.to_string(), json!(v * oscale));
        }
    }
    next
}

fn parse_sweep(v: Option<&Value>, fallback: f64) -> SweepValue {
    match v {
        Some(Value::Number(n)) => SweepValue::Fixed(n.as_f64().unwrap_or(fallback)),
        Some(Value::Array(arr)) if arr.len() == 2 => SweepValue::Sweep([
            arr[0].as_f64().unwrap_or(fallback),
            arr[1].as_f64().unwrap_or(fallback),
        ]),
        _ => SweepValue::Fixed(fallback),
    }
}

/// Reads a `range`: a preset name, an object, or a list of them. The only reader, for
/// animations and text effects alike. An item that is neither an object nor a preset is no
/// range, so the text plays without one.
pub(crate) fn parse_range_selectors(raw: &Value) -> Vec<TextRangeSelector> {
    let list: Vec<&Value> = match raw {
        Value::Array(a) => a.iter().collect(),
        other => vec![other],
    };
    list.into_iter()
        .filter_map(|item| {
            let mut sel = TextRangeSelector::default();
            let obj = item.as_object();
            let preset_name = item
                .as_str()
                .or_else(|| obj.and_then(|m| m.get("preset")).and_then(|v| v.as_str()));
            if let Some(p) = preset_name {
                match p {
                    "typewriter" => {
                        sel.shape = RangeShape::Square;
                        sel.start = Some(SweepValue::Fixed(0.0));
                        sel.end = Some(SweepValue::Sweep([0.0, 1.0]));
                        sel.smoothness = Some(1.0);
                    }
                    "center-out" => {
                        sel.shape = RangeShape::Square;
                        sel.start = Some(SweepValue::Sweep([0.5, 0.0]));
                        sel.end = Some(SweepValue::Sweep([0.5, 1.0]));
                        sel.smoothness = Some(1.0);
                    }
                    "random" => {
                        sel.shape = RangeShape::Square;
                        sel.start = Some(SweepValue::Fixed(0.0));
                        sel.end = Some(SweepValue::Sweep([0.0, 1.0]));
                        sel.smoothness = Some(1.0);
                        sel.order = kino_text::TextUnitOrder::Random;
                        sel.seed = Some(1);
                    }
                    "wave" => {
                        sel.shape = RangeShape::Smooth;
                        sel.start = Some(SweepValue::Fixed(0.0));
                        sel.end = Some(SweepValue::Fixed(0.35));
                        sel.offset = Some(SweepValue::Sweep([-0.35, 1.0]));
                    }
                    _ if obj.is_none() => return None,
                    _ => {}
                }
            } else if obj.is_none() {
                return None;
            }
            if let Some(m) = obj {
                if let Some(s) = m.get("shape").and_then(|v| v.as_str()) {
                    sel.shape = match s {
                        "ramp-up" => RangeShape::RampUp,
                        "ramp-down" => RangeShape::RampDown,
                        "triangle" => RangeShape::Triangle,
                        "round" => RangeShape::Round,
                        "smooth" => RangeShape::Smooth,
                        "wiggly" => RangeShape::Wiggly,
                        _ => RangeShape::Square,
                    };
                }
                if m.contains_key("start") {
                    sel.start = Some(parse_sweep(m.get("start"), 0.0));
                }
                if m.contains_key("end") {
                    sel.end = Some(parse_sweep(m.get("end"), 1.0));
                }
                if m.contains_key("offset") {
                    sel.offset = Some(parse_sweep(m.get("offset"), 0.0));
                }
                if let Some(v) = m.get("smoothness").and_then(|v| v.as_f64()) {
                    sel.smoothness = Some(v);
                }
                if let Some(v) = m.get("easeHigh").and_then(|v| v.as_f64()) {
                    sel.ease_high = Some(v);
                }
                if let Some(v) = m.get("easeLow").and_then(|v| v.as_f64()) {
                    sel.ease_low = Some(v);
                }
                if let Some(v) = m.get("amount").and_then(|v| v.as_f64()) {
                    sel.amount = Some(v);
                }
                if let Some(s) = m.get("order").and_then(|v| v.as_str()) {
                    sel.order = match s {
                        "reverse" => kino_text::TextUnitOrder::Reverse,
                        "random" => kino_text::TextUnitOrder::Random,
                        _ => kino_text::TextUnitOrder::Forward,
                    };
                }
                if let Some(v) = m.get("seed").and_then(|v| v.as_u64()) {
                    sel.seed = Some(v);
                }
                if let Some(s) = m.get("mode").and_then(|v| v.as_str()) {
                    sel.mode = match s {
                        "subtract" => RangeMode::Subtract,
                        "intersect" => RangeMode::Intersect,
                        "min" => RangeMode::Min,
                        "max" => RangeMode::Max,
                        "difference" => RangeMode::Difference,
                        _ => RangeMode::Add,
                    };
                }
                if let Some(v) = m.get("wiggles").and_then(|v| v.as_f64()) {
                    sel.wiggles = Some(v);
                }
                if let Some(v) = m.get("correlation").and_then(|v| v.as_f64()) {
                    sel.correlation = Some(v);
                }
            }
            Some(sel)
        })
        .collect()
}

/// Evaluates text range selector progress for unit `index` of `count`.
pub fn text_range_progress(range: &Value, progress: f64, index: usize, count: usize) -> f64 {
    let selectors = parse_range_selectors(range);
    text_crate_range_progress(&selectors, progress, index, count)
}

/// Text loop unit offset `{ x, y, rotation, scale }`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TextLoopOffset {
    pub x: f64,
    pub y: f64,
    pub rotation: f64,
    pub scale: f64,
}

pub fn text_loop_unit(loop_spec: &TextLoop) -> TextUnit {
    match loop_spec.unit.as_deref() {
        Some("words") => TextUnit::Words,
        Some("lines") => TextUnit::Lines,
        _ => TextUnit::Letters,
    }
}

fn text_loop_noise(seed: i32, index: i32, step: i32, channel: i32) -> f64 {
    let h = behavior_hash_u32(&[seed, index, step, channel]);
    (h as f64 / 0xffff_ffffu32 as f64) * 2.0 - 1.0
}

pub fn text_loop_offset(
    loop_spec: &TextLoop,
    index: usize,
    time: f64,
    from: f64,
    to: f64,
) -> TextLoopOffset {
    let none = TextLoopOffset {
        x: 0.0,
        y: 0.0,
        rotation: 0.0,
        scale: 1.0,
    };
    let (def_amount, def_speed, def_stagger) = match loop_spec.style.as_str() {
        "wave" => (12.0, 1.0, 0.08),
        "float" => (8.0, 0.5, 0.0),
        "pulse" => (12.0, 1.0, 0.08),
        "jitter" => (3.0, 8.0, 0.0),
        _ => return none,
    };
    if !(time > from && time < to) {
        return none;
    }
    let ramp = loop_spec.ramp.unwrap_or(TEXT_LOOP_RAMP).max(0.0);
    let smooth = |t: f64| t * t * (3.0 - 2.0 * t);
    let side = |gap: f64| {
        if ramp > 0.0 {
            smooth((gap / ramp).min(1.0))
        } else {
            1.0
        }
    };
    let strength = (if from.is_finite() {
        side(time - from)
    } else {
        1.0
    }) * (if to.is_finite() { side(to - time) } else { 1.0 });
    if strength <= 0.0 {
        return none;
    }
    let amount = loop_spec.amount.unwrap_or(def_amount) * strength;
    let speed = loop_spec.speed.unwrap_or(def_speed);
    let seed = loop_spec.seed.unwrap_or(1.0).floor() as i64 as i32;
    let stagger = loop_spec.stagger.unwrap_or(def_stagger);
    let local = time - (index as f64) * stagger;
    let turn = 2.0 * PI;
    let idx = index as i32;
    match loop_spec.style.as_str() {
        "wave" => TextLoopOffset {
            y: -amount * (turn * speed * local).sin(),
            ..none
        },
        "pulse" => TextLoopOffset {
            scale: 1.0 + (amount / 100.0) * (0.5 - 0.5 * (turn * speed * local).cos()),
            ..none
        },
        "float" => {
            let pace = speed * (1.0 + 0.25 * text_loop_noise(seed, idx, 0, 0));
            TextLoopOffset {
                y: -amount * (turn * (pace * local + text_loop_noise(seed, idx, 0, 1))).sin(),
                x: 0.3
                    * amount
                    * (PI * pace * local + turn * text_loop_noise(seed, idx, 0, 2)).sin(),
                rotation: 0.0,
                scale: 1.0,
            }
        }
        _ => {
            let step = (speed * local).floor() as i64 as i32;
            TextLoopOffset {
                x: amount * text_loop_noise(seed, idx, step, 0),
                y: amount * text_loop_noise(seed, idx, step, 1),
                rotation: 0.5 * amount * text_loop_noise(seed, idx, step, 2),
                scale: 1.0,
            }
        }
    }
}

// ---- Compatibility, initial value, shadow channels ----

pub fn uses_current_initial_value(animation: &Animation) -> bool {
    matches!(
        animation,
        Animation::Custom(t) if t.preset.is_none() && t.from_current == Some(true)
    )
}

pub fn holds_from_before_start(anim: &TimedAnimation) -> bool {
    anim.fill == Some(AnimationFillMode::Both) && anim.from_current != Some(true)
}

pub fn is_animation_compatible(layer: &Layer, animation: &Animation) -> bool {
    match animation {
        Animation::Composed(c) => c
            .animations
            .iter()
            .all(|member| is_animation_compatible(layer, member)),
        Animation::Effect(_) => layer.layer_type != LayerType::Audio,
        Animation::ChangeText(_) | Animation::Counter(_) => layer.layer_type == LayerType::Text,
        Animation::Hide(_) | Animation::Show(_) => true,
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            if (t.text_anchor.is_some()
                || t.text_clip.is_some()
                || t.preset.as_ref().and_then(|p| p.text) == Some(true))
                && layer.layer_type != LayerType::Text
            {
                return false;
            }
            for key in t.from.keys().chain(t.to.keys()) {
                match key.as_str() {
                    "radius" | "cornerRadii" => {
                        if !matches!(
                            layer.layer_type,
                            LayerType::Rectangle
                                | LayerType::Group
                                | LayerType::Image
                                | LayerType::Video
                        ) {
                            return false;
                        }
                    }
                    "donut" | "sweep" | "startAngle" => {
                        if layer.layer_type != LayerType::Ellipse {
                            return false;
                        }
                    }
                    "spikes" | "starThickness" => {
                        if layer.layer_type != LayerType::Star {
                            return false;
                        }
                    }
                    "stroke" | "strokeWidth" => {
                        if !matches!(
                            layer.layer_type,
                            LayerType::Rectangle
                                | LayerType::Ellipse
                                | LayerType::Star
                                | LayerType::Path
                                | LayerType::Text
                                | LayerType::Group
                                | LayerType::Image
                                | LayerType::Video
                        ) {
                            return false;
                        }
                    }
                    "strokeStart" | "strokeEnd" | "strokeOffset" | "strokeDashOffset" => {
                        if !matches!(
                            layer.layer_type,
                            LayerType::Rectangle
                                | LayerType::Ellipse
                                | LayerType::Star
                                | LayerType::Path
                        ) {
                            return false;
                        }
                    }
                    "repeatCopies" | "repeatX" | "repeatY" | "repeatRotation" | "repeatScale"
                    | "repeatOpacity" | "repeatAnchor" | "repeatAnchorX" | "repeatAnchorY"
                    | "repeatStartOpacity" | "repeatEndOpacity" => {
                        if !matches!(
                            layer.layer_type,
                            LayerType::Rectangle
                                | LayerType::Ellipse
                                | LayerType::Star
                                | LayerType::Path
                                | LayerType::Text
                                | LayerType::Group
                        ) {
                            return false;
                        }
                    }
                    "zigZagSize" | "zigZagRidges" | "offsetPath" | "roundCorners"
                    | "twistAngle" | "bloatAmount" | "wiggleSize" | "wiggleDetail"
                    | "wigglePhase" => {
                        if !matches!(
                            layer.layer_type,
                            LayerType::Rectangle
                                | LayerType::Ellipse
                                | LayerType::Star
                                | LayerType::Path
                        ) {
                            return false;
                        }
                    }
                    "shadow" | "reveal" | "effectPreset" | "backgroundBlur" | "glass" => {
                        if layer.layer_type == LayerType::Audio {
                            return false;
                        }
                    }
                    "letterSpacing" | "lineHeight" | "axes" | "fontWght" | "fontWdth"
                    | "fontOpsz" | "fontSlnt" | "textPath" | "textPathOffset" => {
                        if layer.layer_type != LayerType::Text {
                            return false;
                        }
                    }
                    "camera" | "panDeg" | "tiltDeg" | "rollDeg" | "fovDeg" | "focalLengthMm"
                    | "focusDistance" | "apertureFstop" | "dofStrength" | "handheldShake"
                    | "handheldFreqHz" => {
                        if layer.layer_type != LayerType::Camera {
                            return false;
                        }
                    }
                    key if StandSpec::CHANNELS.contains(&key) => {
                        if layer.stand.is_none() {
                            return false;
                        }
                    }
                    "volume" | "lowpass" | "highpass" => {
                        if !matches!(layer.layer_type, LayerType::Video | LayerType::Audio) {
                            return false;
                        }
                    }
                    "speed"
                        if !matches!(
                            layer.layer_type,
                            LayerType::Video | LayerType::Audio | LayerType::Image
                        ) =>
                    {
                        return false;
                    }
                    "clipTime" if layer.layer_type != LayerType::Video => return false,
                    _ => {}
                }
            }
            true
        }
    }
}

fn value_to_geom_shadow(v: Option<&Value>) -> Option<GeomShadow> {
    let obj = v?.as_object()?;
    Some(GeomShadow {
        color: obj
            .get("color")
            .and_then(|c| c.as_str())
            .unwrap_or("#000000")
            .to_string(),
        x: obj.get("x").and_then(|n| n.as_f64()).unwrap_or(0.0),
        y: obj.get("y").and_then(|n| n.as_f64()).unwrap_or(4.0),
        blur: obj.get("blur").and_then(|n| n.as_f64()).unwrap_or(12.0),
    })
}

fn geom_shadow_to_value(s: Option<GeomShadow>) -> Value {
    match s {
        None => Value::Null,
        Some(s) => json!({ "color": s.color, "x": s.x, "y": s.y, "blur": s.blur }),
    }
}

fn interpolate_shadow_channels_value(
    current: Option<&Value>,
    from: Option<&Value>,
    to: Option<&Value>,
    progress: f64,
    channels: Option<&[ShadowChannel]>,
) -> Value {
    let selected: &[ShadowChannel] = match channels {
        Some(c) if !c.is_empty() && c.len() < ALL_SHADOW_CHANNELS.len() => c,
        _ => {
            let f = value_to_geom_shadow(from);
            let t = value_to_geom_shadow(to);
            return geom_shadow_to_value(interpolate_shadow(f.as_ref(), t.as_ref(), progress));
        }
    };
    let cur = value_to_geom_shadow(current);
    let mut result = cur
        .clone()
        .unwrap_or_else(|| transparent_shadow(&GeomShadow::default_drop_shadow()));
    let from_s = value_to_geom_shadow(from);
    let to_s = value_to_geom_shadow(to);

    if from_s.is_none() && to_s.is_none() {
        let Some(c) = cur else {
            return Value::Null;
        };
        if !selected.contains(&ShadowChannel::Opacity) {
            return geom_shadow_to_value(Some(c));
        }
        result.color = with_shadow_alpha(&result.color, 0.0);
        return geom_shadow_to_value(Some(result));
    }
    let sample_from = from_s
        .clone()
        .unwrap_or_else(|| transparent_shadow(to_s.as_ref().unwrap()));
    let sample_to = to_s
        .clone()
        .unwrap_or_else(|| transparent_shadow(from_s.as_ref().unwrap()));
    let sample = interpolate_shadow(Some(&sample_from), Some(&sample_to), progress)
        .unwrap_or_else(GeomShadow::default_drop_shadow);

    if selected.contains(&ShadowChannel::Color) {
        let cur_alpha = shadow_alpha(&result.color);
        result.color = with_shadow_alpha(&sample.color, cur_alpha);
    }
    if selected.contains(&ShadowChannel::Opacity) {
        let sample_alpha = shadow_alpha(&sample.color);
        result.color = with_shadow_alpha(&result.color, sample_alpha);
    }
    if selected.contains(&ShadowChannel::X) {
        result.x = sample.x;
    }
    if selected.contains(&ShadowChannel::Y) {
        result.y = sample.y;
    }
    if selected.contains(&ShadowChannel::Blur) {
        result.blur = sample.blur;
    }
    geom_shadow_to_value(Some(result))
}

fn value_to_geom_paint(v: &Value) -> Option<GeomPaint> {
    if let Some(s) = v.as_str() {
        return Some(GeomPaint::Solid(s.to_string()));
    }
    let obj = v.as_object()?;
    let kind = match obj.get("type")?.as_str()? {
        "linear" => GeomGradKind::Linear,
        "radial" => GeomGradKind::Radial,
        _ => return None,
    };
    let angle = obj.get("angle").and_then(|v| v.as_f64()).unwrap_or(0.0);
    let stops: Vec<GeomGradStop> = obj
        .get("stops")?
        .as_array()?
        .iter()
        .filter_map(|s| {
            let so = s.as_object()?;
            Some(GeomGradStop {
                offset: so.get("offset")?.as_f64()?,
                color: so.get("color")?.as_str()?.to_string(),
            })
        })
        .collect();
    Some(GeomPaint::Gradient(GeomGradPaint { kind, angle, stops }))
}

fn geom_paint_to_value(p: &GeomPaint) -> Value {
    match p {
        GeomPaint::Solid(s) => Value::String(s.clone()),
        GeomPaint::Gradient(g) => {
            let kind = match g.kind {
                GeomGradKind::Linear => "linear",
                GeomGradKind::Radial => "radial",
            };
            let stops: Vec<Value> = g
                .stops
                .iter()
                .map(|s| json!({ "offset": s.offset, "color": s.color }))
                .collect();
            json!({ "type": kind, "angle": g.angle, "stops": stops })
        }
    }
}

fn interpolate_json_value(from: &Value, to: &Value, progress: f64) -> Value {
    match (from, to) {
        (Value::Number(a), Value::Number(b)) => {
            if let (Some(fa), Some(fb)) = (a.as_f64(), b.as_f64()) {
                return json!(fa + (fb - fa) * progress);
            }
        }
        (Value::String(a), Value::String(b)) => {
            if let Some(color) = mix_hex_color(a, b, progress) {
                return Value::String(color);
            }
            return Value::String(if progress >= 1.0 {
                b.clone()
            } else {
                a.clone()
            });
        }
        (Value::Array(a), Value::Array(b)) if a.len() == b.len() => {
            return Value::Array(
                a.iter()
                    .zip(b.iter())
                    .map(|(x, y)| interpolate_json_value(x, y, progress))
                    .collect(),
            );
        }
        (Value::Object(a), Value::Object(b))
            if a.len() == b.len() && a.keys().all(|k| b.contains_key(k)) =>
        {
            let mut res = Map::with_capacity(a.len());
            for (k, va) in a {
                res.insert(k.clone(), interpolate_json_value(va, &b[k], progress));
            }
            return Value::Object(res);
        }
        _ => {}
    }
    if progress >= 1.0 {
        to.clone()
    } else {
        from.clone()
    }
}

fn is_power_fade(anim: &TimedAnimation, from: &Value, to: &Value) -> bool {
    let is_linear = matches!(&anim.easing, EasingSpec::Named(s) if s == "linear");
    if !is_linear || anim.discrete.is_some() {
        return false;
    }
    let (Some(f), Some(t)) = (from.as_f64(), to.as_f64()) else {
        return false;
    };
    f != t && (f == 0.0 || t == 0.0)
}

fn equal_power_progress(from: f64, progress: f64) -> f64 {
    if from == 0.0 {
        (progress * PI / 2.0).sin()
    } else {
        1.0 - (progress * PI / 2.0).cos()
    }
}

// ---- Core animation evaluator ----

/// Per-unit group index/count used when an animation opts into per-op unit timing.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UnitGroupPosition {
    pub index: usize,
    pub count: usize,
}

/// Evaluation context passed to `evaluate_layer`.
#[derive(Default)]
pub struct EvalContext<'a> {
    pub unit_index: usize,
    pub unit_count: usize,
    pub unit: Option<TextUnit>,
    pub unit_groups: Option<HashMap<TextUnit, UnitGroupPosition>>,
    pub text_unit_bounds: Option<HashMap<TextUnit, kino_geom::BoundingBox>>,
    pub fonts: Option<&'a FontRegistry>,
    /// Where the scene ends, when known: see `media_shown`.
    pub scene_end: Option<f64>,
}

impl<'a> EvalContext<'a> {
    pub fn layer_default() -> Self {
        Self {
            unit_index: 0,
            unit_count: 1,
            unit: None,
            unit_groups: None,
            text_unit_bounds: None,
            fonts: None,
            scene_end: None,
        }
    }
}

fn has_per_op_unit_opt_in(anim: &TimedAnimation) -> bool {
    anim.text_anchor.is_some()
        || anim.text_clip.is_some()
        || anim.preset.as_ref().and_then(|p| p.text) == Some(true)
}

fn operation_unit_index(anim: &TimedAnimation, ctx: &EvalContext<'_>) -> usize {
    if has_per_op_unit_opt_in(anim)
        && let Some(groups) = &ctx.unit_groups
    {
        let mode = anim.unit.unwrap_or(TextUnit::Layer);
        return groups.get(&mode).map(|g| g.index).unwrap_or(0);
    }
    if let Some(ctx_unit) = ctx.unit
        && anim.unit.unwrap_or(TextUnit::Layer) != ctx_unit
    {
        return 0;
    }
    ctx.unit_index
}

fn operation_unit_count(anim: &TimedAnimation, ctx: &EvalContext<'_>) -> usize {
    if has_per_op_unit_opt_in(anim)
        && let Some(groups) = &ctx.unit_groups
    {
        let mode = anim.unit.unwrap_or(TextUnit::Layer);
        return groups.get(&mode).map(|g| g.count).unwrap_or(1).max(1);
    }
    if let Some(ctx_unit) = ctx.unit
        && anim.unit.unwrap_or(TextUnit::Layer) != ctx_unit
    {
        return 1;
    }
    ctx.unit_count.max(1)
}

/// Computes an animation's stagger offset for the unit being evaluated.
pub fn operation_stagger(anim: &TimedAnimation, ctx: &EvalContext<'_>) -> f64 {
    let stagger = anim.stagger.unwrap_or(0.0);
    if has_per_op_unit_opt_in(anim)
        && let Some(groups) = &ctx.unit_groups
    {
        let mode = anim.unit.unwrap_or(TextUnit::Layer);
        return groups
            .get(&mode)
            .map(|g| unit_delay(anim, g.index, g.count))
            .unwrap_or(0.0);
    }
    let has_delays = anim.delays.as_ref().is_some_and(|d| !d.is_empty());
    if (stagger <= 0.0 && !has_delays)
        || ctx
            .unit
            .is_some_and(|u| anim.unit.unwrap_or(TextUnit::Layer) != u)
    {
        return 0.0;
    }
    unit_delay(anim, ctx.unit_index, ctx.unit_count.max(1))
}

#[derive(Clone)]
struct OrderedAnim {
    animation: Animation,
    index: usize,
}

fn ordered_animations(animations: Vec<Animation>) -> Vec<OrderedAnim> {
    let mut list: Vec<OrderedAnim> = animations
        .into_iter()
        .enumerate()
        .map(|(index, animation)| OrderedAnim { animation, index })
        .collect();
    list.sort_by(|a, b| {
        let sa = if a.animation.start().is_finite() {
            a.animation.start()
        } else {
            0.0
        };
        let sb = if b.animation.start().is_finite() {
            b.animation.start()
        } else {
            0.0
        };
        sa.total_cmp(&sb).then(a.index.cmp(&b.index))
    });
    list
}

fn is_move_animation(anim: &Animation) -> bool {
    let Animation::Custom(t) = anim else {
        return false;
    };
    let mut count = 0usize;
    for k in t.from.keys().chain(t.to.keys()) {
        if k != "x" && k != "y" {
            return false;
        }
        count += 1;
    }
    count > 0
}

fn map_layer_matrix(state: &Map<String, Value>) -> Affine2D {
    let num = |k: &str, fb: f64| state.get(k).and_then(|v| v.as_f64()).unwrap_or(fb);
    let anchor = state
        .get("anchor")
        .and_then(|v| v.as_array())
        .and_then(|a| {
            if a.len() == 2 {
                Some([a[0].as_f64()?, a[1].as_f64()?])
            } else {
                None
            }
        });
    layer_matrix(&LayerTransform {
        x: num("x", 0.0),
        y: num("y", 0.0),
        width: num("width", 0.0),
        height: num("height", 0.0),
        rotation: num("rotation", 0.0),
        scale_x: num("scaleX", 1.0),
        scale_y: num("scaleY", 1.0),
        skew_x: num("skewX", 0.0),
        skew_y: num("skewY", 0.0),
        anchor,
    })
}

fn with_resolved_from(anim: &TimedAnimation, initial: &Map<String, Value>) -> TimedAnimation {
    let mut resolved = anim.clone();
    let mut from = BTreeMap::new();
    let keys: HashSet<&str> = anim
        .from
        .keys()
        .chain(anim.to.keys())
        .map(String::as_str)
        .collect();
    for key in keys {
        let val = if key == "reveal" {
            serde_json::to_value(normalize_reveal_value(initial.get("reveal")))
                .unwrap_or(Value::Null)
        } else if key == "cornerRadii" && initial.get("cornerRadii").is_none_or(|v| v.is_null()) {
            let r = initial
                .get("radius")
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0);
            json!([r, r, r, r])
        } else if let Some(v) = initial.get(key) {
            v.clone()
        } else if let Some(v) = anim.from.get(key) {
            v.clone()
        } else {
            Value::Null
        };
        from.insert(key.to_string(), val);
    }
    resolved.from = from;
    resolved.from_current = None;
    resolved
}

struct KeyedStepResult {
    from: BTreeMap<String, Value>,
    to: BTreeMap<String, Value>,
    eased: f64,
    ease: Option<EasingSpec>,
    index: Option<usize>,
}

fn keyed_step(anim: &TimedAnimation, keys: &[AnimationKey], progress: f64) -> KeyedStepResult {
    let first = &keys[0];
    let last = &keys[keys.len() - 1];
    if progress <= first.t {
        return KeyedStepResult {
            from: first.value.clone(),
            to: first.value.clone(),
            eased: 0.0,
            ease: None,
            index: None,
        };
    }
    if progress >= last.t {
        return KeyedStepResult {
            from: last.value.clone(),
            to: last.value.clone(),
            eased: 1.0,
            ease: None,
            index: None,
        };
    }
    let mut index = 0usize;
    while index < keys.len() - 2 && progress >= keys[index + 1].t {
        index += 1;
    }
    let a = &keys[index];
    let b = &keys[index + 1];
    let share = (progress - a.t) / (b.t - a.t);
    let ease = a.ease.clone().unwrap_or_else(|| anim.easing.clone());
    let eased = easing_at_or_linear(Some(&ease), share, anim.intensity);
    KeyedStepResult {
        from: a.value.clone(),
        to: b.value.clone(),
        eased,
        ease: Some(ease),
        index: Some(index),
    }
}

struct OvershootMoveInfo {
    from: Option<BTreeMap<String, Value>>,
    to: Option<BTreeMap<String, Value>>,
    rate: f64,
    step: f64,
    is_keyed: bool,
}

fn eval_single_progress(anim: &TimedAnimation, progress: f64, ctx: &EvalContext<'_>) -> f64 {
    let raw = easing_at_or_linear(Some(&anim.easing), progress, anim.intensity);
    let eased = discrete_progress(anim.discrete.as_ref(), raw);
    match &anim.range {
        Some(r) => text_range_progress(
            r,
            eased,
            operation_unit_index(anim, ctx),
            operation_unit_count(anim, ctx),
        ),
        None => eased,
    }
}

fn overshoot_move_info(
    anim: &TimedAnimation,
    duration: f64,
    ctx: &EvalContext<'_>,
) -> OvershootMoveInfo {
    let step = (END_TIME / duration).min(1.0);
    if let Some(keys) = &anim.keys
        && keys.len() > 1
    {
        let a = &keys[keys.len() - 2];
        let b = &keys[keys.len() - 1];
        let ease = a.ease.clone().unwrap_or_else(|| anim.easing.clone());
        let span = b.t - a.t;
        let share = (step / if span != 0.0 { span } else { 1.0 }).min(1.0);
        let slope = (easing_at_or_linear(Some(&ease), 1.0, anim.intensity)
            - easing_at_or_linear(Some(&ease), 1.0 - share, anim.intensity))
            / share;
        let rate = if b.t < 1.0 || span.is_nan() || span <= 0.0 {
            0.0
        } else {
            slope / (span * duration)
        };
        return OvershootMoveInfo {
            from: Some(a.value.clone()),
            to: Some(b.value.clone()),
            rate,
            step,
            is_keyed: true,
        };
    }
    let rate = (eval_single_progress(anim, 1.0, ctx) - eval_single_progress(anim, 1.0 - step, ctx))
        / (step * duration);
    OvershootMoveInfo {
        from: None,
        to: None,
        rate,
        step,
        is_keyed: false,
    }
}

fn shadow_channels_of(anim: &TimedAnimation) -> &[ShadowChannel] {
    match anim.shadow_channels.as_deref() {
        Some(c) if !c.is_empty() => c,
        _ => &ALL_SHADOW_CHANNELS,
    }
}

fn shadow_channel_name(ch: ShadowChannel) -> &'static str {
    match ch {
        ShadowChannel::Color => "shadow:color",
        ShadowChannel::Opacity => "shadow:opacity",
        ShadowChannel::X => "shadow:x",
        ShadowChannel::Y => "shadow:y",
        ShadowChannel::Blur => "shadow:blur",
    }
}

fn claim_keys(claimed: &mut HashSet<String>, keys: &[String], anim: &TimedAnimation) {
    for key in keys {
        if key == "shadow" {
            for &ch in shadow_channels_of(anim) {
                claimed.insert(shadow_channel_name(ch).to_string());
            }
        } else {
            claimed.insert(key.clone());
        }
    }
}

fn merge_axes_value(
    target_axes: Option<&Value>,
    font_weight: f64,
    from_v: &Value,
    to_v: &Value,
    eased: f64,
) -> Value {
    let to_map = |v: &Value| -> BTreeMap<String, f64> {
        v.as_object()
            .map(|o| {
                o.iter()
                    .filter_map(|(k, val)| val.as_f64().map(|n| (k.clone(), n)))
                    .collect()
            })
            .unwrap_or_default()
    };
    let mut base = target_axes.map(to_map).unwrap_or_default();
    let interp = interpolate_axes(&to_map(from_v), &to_map(to_v), eased, font_weight, &base);
    for (k, v) in interp {
        base.insert(k, v);
    }
    serde_json::to_value(base).unwrap_or(Value::Object(Map::new()))
}

#[allow(clippy::too_many_arguments)]
fn interpolate_channel(
    key: &str,
    target: &Map<String, Value>,
    anim: &TimedAnimation,
    from_v: &Value,
    to_v: &Value,
    eased: f64,
    progress: f64,
    has_step: bool,
) -> Value {
    match key {
        "path" => {
            if let (Some(fs), Some(ts)) = (from_v.as_str(), to_v.as_str())
                && let Ok(p) = interpolate_path(fs, ts, eased)
            {
                return Value::String(p);
            }
            if eased >= 1.0 {
                to_v.clone()
            } else {
                from_v.clone()
            }
        }
        "fill" | "stroke" => {
            if let (Some(fp), Some(tp)) = (value_to_geom_paint(from_v), value_to_geom_paint(to_v)) {
                return geom_paint_to_value(&interpolate_paint(&fp, &tp, eased));
            }
            interpolate_json_value(from_v, to_v, eased)
        }
        "shadow" => interpolate_shadow_channels_value(
            target.get("shadow"),
            Some(from_v),
            Some(to_v),
            eased,
            anim.shadow_channels.as_deref(),
        ),
        "reveal" => {
            let f = normalize_reveal_value(Some(from_v));
            let t = normalize_reveal_value(Some(to_v));
            serde_json::to_value(interpolate_reveal(&f, &t, eased)).unwrap_or(Value::Null)
        }
        "axes" => {
            let fw = target
                .get("fontWeight")
                .and_then(|v| v.as_f64())
                .unwrap_or(400.0);
            merge_axes_value(target.get("axes"), fw, from_v, to_v, eased)
        }
        "values" => {
            let mut merged = target
                .get("values")
                .and_then(|v| v.as_object())
                .cloned()
                .unwrap_or_default();
            if let Value::Object(interp) = interpolate_json_value(from_v, to_v, eased) {
                for (k, v) in interp {
                    merged.insert(k, v);
                }
            }
            Value::Object(merged)
        }
        "camera" | "textPath" => {
            let mut merged = target
                .get(key)
                .and_then(|v| v.as_object())
                .cloned()
                .unwrap_or_default();
            if let Value::Object(interp) = interpolate_json_value(from_v, to_v, eased) {
                for (k, v) in interp {
                    merged.insert(k, v);
                }
            }
            Value::Object(merged)
        }
        "volume" if !has_step && is_power_fade(anim, from_v, to_v) => {
            let fv = from_v.as_f64().unwrap_or(0.0);
            let tv = to_v.as_f64().unwrap_or(0.0);
            let ep = equal_power_progress(fv, progress);
            json!(fv + (tv - fv) * ep)
        }
        _ => interpolate_json_value(from_v, to_v, eased),
    }
}

struct RecordedResize {
    anchor: ResizeAnchor,
    dw: f64,
    dh: f64,
    width_before: f64,
    width_after: f64,
    transform: Map<String, Value>,
}

struct RecordedPivot {
    mode: TextUnit,
    before: Affine2D,
    after: Affine2D,
}

#[allow(clippy::too_many_arguments)]
fn apply_operations(
    target: &mut Map<String, Value>,
    layer: &Layer,
    layer_map: &Map<String, Value>,
    ordered: &[OrderedAnim],
    time: f64,
    ctx: &EvalContext<'_>,
    only_keys: Option<&[&str]>,
    include_alignment: bool,
    initial_states: &mut HashMap<usize, Map<String, Value>>,
    mut resizes: Option<&mut Vec<RecordedResize>>,
    mut pivots: Option<&mut Vec<RecordedPivot>>,
) {
    let mut alignment: Option<f64> = None;
    let mut claimed: HashSet<String> = HashSet::new();
    let mut hidden_ahead = false;
    let (can_w, can_h) = resizable_sides(layer);

    for index in 0..ordered.len() {
        let orig_anim = &ordered[index].animation;
        match orig_anim {
            Animation::Hide(v) => {
                let hide_start = if v.start.is_finite() { v.start } else { 0.0 };
                let mut canceled = false;
                for next in &ordered[index + 1..] {
                    let ns = if next.animation.start().is_finite() {
                        next.animation.start()
                    } else {
                        0.0
                    };
                    if ns > hide_start + 1e-6 {
                        break;
                    }
                    if matches!(next.animation, Animation::Show(_)) {
                        canceled = true;
                        break;
                    }
                }
                if !canceled {
                    if hide_start > time + VISIBILITY_TIME_TOLERANCE {
                        hidden_ahead = true;
                    } else {
                        claimed.clear();
                    }
                }
                continue;
            }
            Animation::Show(_)
            | Animation::Effect(_)
            | Animation::ChangeText(_)
            | Animation::Counter(_)
            | Animation::Composed(_) => continue,
            _ => {}
        }

        if !is_animation_compatible(layer, orig_anim) {
            continue;
        }
        let kind_str = orig_anim.kind_str();
        let mut anim = match orig_anim {
            Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t.clone(),
            _ => continue,
        };

        // Explicit text preset dynamic line-height travel
        if let Some(preset) = &anim.preset
            && preset.text == Some(true)
            && let Ok(values) = preset_values(preset, layer)
        {
            for key in ["x", "y"] {
                let Some(vf) = values.from.get(key).and_then(|v| v.as_f64()) else {
                    continue;
                };
                let vt = values.to.get(key).and_then(|v| v.as_f64()).unwrap_or(0.0);
                let delta = vf - vt;
                let layer_val = if key == "x" { layer.x } else { layer.y };
                if kind_str == "in" {
                    let to_val = anim
                        .to
                        .get(key)
                        .and_then(|v| v.as_f64())
                        .unwrap_or(layer_val);
                    anim.from.insert(key.to_string(), json!(to_val + delta));
                } else {
                    let from_val = anim
                        .from
                        .get(key)
                        .and_then(|v| v.as_f64())
                        .unwrap_or(layer_val);
                    anim.to.insert(key.to_string(), json!(from_val - delta));
                }
            }
        }

        if anim.scatter.is_some() {
            let unit_idx = operation_unit_index(&anim, ctx);
            anim = apply_scatter_to_anim(&anim, kind_str, unit_idx);
        }

        let start = (if anim.start.is_finite() {
            anim.start
        } else {
            0.0
        }) + operation_stagger(&anim, ctx);

        if uses_current_initial_value(orig_anim) && time >= start {
            let init =
                compute_initial_state(layer, layer_map, ordered, index, start, ctx, initial_states);
            anim = with_resolved_from(&anim, &init);
        }

        let mut keys: Vec<String> = Vec::new();
        for k in anim.from.keys().chain(anim.to.keys()) {
            if !keys.contains(k) {
                keys.push(k.clone());
            }
        }
        let follows_path = is_move_animation(orig_anim)
            && anim
                .motion_path
                .as_ref()
                .is_some_and(|mp| !mp.points.is_empty());
        let aligns = follows_path
            && anim.motion_path.as_ref().is_some_and(|mp| mp.align_to_path)
            && only_keys.is_none_or(|ok| ok.contains(&"rotation"));
        if let Some(ok) = only_keys {
            keys.retain(|k| ok.contains(&k.as_str()));
        }
        if keys.is_empty() && !aligns {
            continue;
        }

        let before_w = target.get("width").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let before_h = target.get("height").and_then(|v| v.as_f64()).unwrap_or(0.0);
        let track_transform =
            pivots.is_some() && keys.iter().any(|k| TRANSFORM_KEYS.contains(&k.as_str()));
        let before_mat = if track_transform {
            Some(map_layer_matrix(target))
        } else {
            None
        };

        if time < start {
            if !hidden_ahead {
                let mut changed = false;
                if kind_str == "in" {
                    for (key, from_val) in &anim.from {
                        if let Some(ok) = only_keys
                            && !ok.contains(&key.as_str())
                        {
                            continue;
                        }
                        if key == "shadow" {
                            let unclaimed: Vec<ShadowChannel> = shadow_channels_of(&anim)
                                .iter()
                                .copied()
                                .filter(|&ch| !claimed.contains(shadow_channel_name(ch)))
                                .collect();
                            if unclaimed.is_empty() {
                                continue;
                            }
                            changed = true;
                            let val = interpolate_shadow_channels_value(
                                target.get("shadow"),
                                Some(from_val),
                                anim.to.get("shadow"),
                                0.0,
                                Some(&unclaimed),
                            );
                            target.insert("shadow".to_string(), val);
                            continue;
                        }
                        if claimed.contains(key) {
                            continue;
                        }
                        changed = true;
                        let val = if key == "axes" {
                            let fw = target
                                .get("fontWeight")
                                .and_then(|v| v.as_f64())
                                .unwrap_or(400.0);
                            merge_axes_value(
                                target.get("axes"),
                                fw,
                                from_val,
                                anim.to.get("axes").unwrap_or(from_val),
                                0.0,
                            )
                        } else if key == "values" {
                            let mut merged = target
                                .get("values")
                                .and_then(|v| v.as_object())
                                .cloned()
                                .unwrap_or_default();
                            if let Some(fv) = from_val.as_object() {
                                for (k, v) in fv {
                                    merged.insert(k.clone(), v.clone());
                                }
                            }
                            Value::Object(merged)
                        } else {
                            from_val.clone()
                        };
                        target.insert(key.clone(), val);
                    }
                    if anim.from.contains_key("effectPreset")
                        && only_keys.is_none_or(|ok| ok.contains(&"effectPreset"))
                        && !claimed.contains("effectPreset")
                    {
                        target.insert(
                            "_effectPresetOperation".to_string(),
                            json!({ "id": anim.id, "start": anim.start }),
                        );
                    }
                    if keys.iter().any(|k| k == "opacity") && !claimed.contains("opacity") {
                        if anim.discrete.is_some() {
                            target.insert(
                                "_discreteOpacity".to_string(),
                                Value::String(format!("{}:0", anim.id)),
                            );
                        } else {
                            target.remove("_discreteOpacity");
                        }
                    }
                    if changed {
                        record_resize_if_needed(
                            &mut resizes,
                            &anim,
                            start,
                            before_w,
                            before_h,
                            target,
                            can_w,
                            can_h,
                            layer,
                            layer_map,
                            ordered,
                            ctx,
                            initial_states,
                        );
                        if let (Some(pv), Some(bm)) = (&mut pivots, before_mat)
                            && layer.layer_type == LayerType::Text
                            && let Some(ta) = anim.text_anchor
                            && ta != TextUnit::Layer
                        {
                            pv.push(RecordedPivot {
                                mode: ta,
                                before: bm,
                                after: map_layer_matrix(target),
                            });
                        }
                    }
                } else if holds_from_before_start(&anim) {
                    for key in &keys {
                        let Some(from_val) = anim.from.get(key) else {
                            continue;
                        };
                        if key == "shadow" {
                            let unclaimed: Vec<ShadowChannel> = shadow_channels_of(&anim)
                                .iter()
                                .copied()
                                .filter(|&ch| !claimed.contains(shadow_channel_name(ch)))
                                .collect();
                            if unclaimed.is_empty() {
                                continue;
                            }
                            let val = if unclaimed.len() == ALL_SHADOW_CHANNELS.len() {
                                from_val.clone()
                            } else {
                                interpolate_shadow_channels_value(
                                    target.get("shadow"),
                                    Some(from_val),
                                    anim.to.get("shadow"),
                                    0.0,
                                    Some(&unclaimed),
                                )
                            };
                            target.insert("shadow".to_string(), val);
                            continue;
                        }
                        if !claimed.contains(key) {
                            let val = if key == "values" {
                                let mut merged = target
                                    .get("values")
                                    .and_then(|v| v.as_object())
                                    .cloned()
                                    .unwrap_or_default();
                                if let Some(fv) = from_val.as_object() {
                                    for (k, v) in fv {
                                        merged.insert(k.clone(), v.clone());
                                    }
                                }
                                Value::Object(merged)
                            } else {
                                from_val.clone()
                            };
                            target.insert(key.clone(), val);
                        }
                    }
                    if let (Some(pv), Some(bm)) = (&mut pivots, before_mat)
                        && layer.layer_type == LayerType::Text
                        && let Some(ta) = anim.text_anchor
                        && ta != TextUnit::Layer
                    {
                        pv.push(RecordedPivot {
                            mode: ta,
                            before: bm,
                            after: map_layer_matrix(target),
                        });
                    }
                }
                claim_keys(&mut claimed, &keys, &anim);
            }
            continue;
        }

        claim_keys(&mut claimed, &keys, &anim);

        let duration = if anim.duration.is_finite() {
            anim.duration
        } else {
            0.0
        };
        let local = behavior_time(anim.behavior.as_ref(), time - start, duration);
        let offsets = anim.behavior.as_ref().filter(|b| has_offsets(Some(b)));
        let after = time - start - duration;
        let overshoot = anim
            .behavior
            .as_ref()
            .and_then(|b| b.overshoot.as_ref())
            .filter(|ov| after > 0.0 && duration > 0.0 && after < ov.settle.unwrap_or(0.0));
        let last_move = overshoot.map(|_| overshoot_move_info(&anim, duration, ctx));

        if let Some(b) = &anim.behavior
            && b.loop_mode
                .as_ref()
                .is_some_and(|l| l.mode == kino_schema::LoopMode::Cycle)
            && duration > 0.0
        {
            let pass = ((time - start) / duration).floor() as i64;
            let prev = target
                .get("_loopPass")
                .and_then(|v| v.as_str())
                .unwrap_or("");
            target.insert(
                "_loopPass".to_string(),
                Value::String(format!("{prev}{}:{pass};", anim.id)),
            );
        }

        let spring_spec = anim.spring_physics();
        let mut progress = if duration <= 0.0 {
            1.0
        } else {
            (local / duration).clamp(0.0, 1.0)
        };
        if progress > 1.0 - 1e-12 {
            progress = 1.0;
        }
        let raw_eased = if let Some(sp) = spring_spec {
            spring_progress(sp, local.max(0.0), sp.initial_velocity).value
        } else {
            easing_at_or_linear(Some(&anim.easing), progress, anim.intensity)
        };
        let mut eased = discrete_progress(anim.discrete.as_ref(), raw_eased);
        let step = anim
            .keys
            .as_ref()
            .filter(|ks| ks.len() > 1)
            .map(|ks| keyed_step(&anim, ks, progress));

        let (step_from, step_to, step_ease_is_steps, step_idx) = if let Some(s) = &step {
            eased = s.eased;
            let is_steps = matches!(&s.ease, Some(EasingSpec::Named(n)) if n == "steps");
            (&s.from, &s.to, is_steps, s.index)
        } else {
            let is_steps = matches!(&anim.easing, EasingSpec::Named(n) if n == "steps");
            (&anim.from, &anim.to, is_steps, None)
        };

        if step_ease_is_steps {
            let prev = target.get(STEPS_AT).and_then(|v| v.as_str()).unwrap_or("");
            let idx_prefix = step_idx.map(|i| format!("{i}/")).unwrap_or_default();
            target.insert(
                STEPS_AT.to_string(),
                Value::String(format!("{prev}{}:{idx_prefix}{eased};", anim.id)),
            );
        }
        if let Some(off) = offsets {
            let jumps = behavior_jumps(Some(off), local, duration);
            if !jumps.is_empty() {
                let prev = target.get(STEPS_AT).and_then(|v| v.as_str()).unwrap_or("");
                target.insert(
                    STEPS_AT.to_string(),
                    Value::String(format!("{prev}{}:{jumps};", anim.id)),
                );
            }
        }

        if let Some(range) = &anim.range {
            eased = text_range_progress(
                range,
                eased,
                operation_unit_index(&anim, ctx),
                operation_unit_count(&anim, ctx),
            );
        }

        if keys.iter().any(|k| k == "opacity") {
            if anim.discrete.is_some() {
                target.insert(
                    "_discreteOpacity".to_string(),
                    Value::String(format!("{}:{eased}", anim.id)),
                );
            } else {
                target.remove("_discreteOpacity");
            }
        }

        for key in &keys {
            if follows_path && (key == "x" || key == "y") {
                continue;
            }
            let from_val = step_from
                .get(key)
                .or_else(|| target.get(key))
                .cloned()
                .unwrap_or(Value::Null);
            let to_val = step_to
                .get(key)
                .or_else(|| target.get(key))
                .cloned()
                .unwrap_or(Value::Null);
            let mut next_val = if let (Some(sp), None, Some(fv), Some(tv)) =
                (spring_spec, &step, from_val.as_f64(), to_val.as_f64())
                && anim.range.is_none()
                && anim.discrete.is_none()
            {
                let v_in =
                    compute_incoming_velocity_at(layer, layer_map, ordered, index, start, key, ctx);
                let mut val =
                    solve_spring(sp, fv, tv, local.max(0.0), v_in + sp.initial_velocity).value;
                if key == "opacity" {
                    val = val.clamp(0.0, 1.0);
                }
                json!(val)
            } else {
                interpolate_channel(
                    key,
                    target,
                    &anim,
                    &from_val,
                    &to_val,
                    eased,
                    progress,
                    step.is_some(),
                )
            };
            if let (Some(off), Some(mut n)) = (offsets, next_val.as_f64()) {
                n += behavior_offset(Some(off), key, local.min(duration), duration);
                if key == "opacity" {
                    n = n.clamp(0.0, 1.0);
                }
                next_val = json!(n);
            }
            if let (Some(ov), Some(lm), Some(mut n)) = (overshoot, &last_move, next_val.as_f64()) {
                let lf = lm
                    .from
                    .as_ref()
                    .and_then(|m| m.get(key))
                    .unwrap_or(&from_val)
                    .as_f64();
                let lt = lm
                    .to
                    .as_ref()
                    .and_then(|m| m.get(key))
                    .unwrap_or(&to_val)
                    .as_f64();
                if let (Some(lf), Some(lt)) = (lf, lt) {
                    n += overshoot_offset(ov, after, lt - lf, (lt - lf) * lm.rate);
                    if key == "opacity" {
                        n = n.clamp(0.0, 1.0);
                    }
                    next_val = json!(n);
                }
            }
            target.insert(key.clone(), next_val);
        }

        if keys.iter().any(|k| k == "effectPreset") {
            target.insert(
                "_effectPresetOperation".to_string(),
                json!({ "id": anim.id, "start": anim.start }),
            );
        }

        if follows_path && let Some(mp) = &anim.motion_path {
            let start_pt = Point::new(
                anim.from
                    .get("x")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(layer.x),
                anim.from
                    .get("y")
                    .and_then(|v| v.as_f64())
                    .unwrap_or(layer.y),
            );
            let end_pt = Point::new(
                anim.to.get("x").and_then(|v| v.as_f64()).unwrap_or(layer.x),
                anim.to.get("y").and_then(|v| v.as_f64()).unwrap_or(layer.y),
            );
            let geom_mp = GeomMotionPath {
                points: mp
                    .points
                    .iter()
                    .map(|p| MotionPathNode {
                        x: p.x,
                        y: p.y,
                        handle_in: Point::new(p.in_handle.x, p.in_handle.y),
                        handle_out: Point::new(p.out_handle.x, p.out_handle.y),
                    })
                    .collect(),
                bezier_controls: mp.bezier_controls,
                align_to_path: mp.align_to_path,
                alignment_offset: mp.alignment_offset,
            };
            if let Ok(mut pose) = motion_path_at(start_pt, end_pt, Some(&geom_mp), eased) {
                if let (Some(ov), Some(lm)) = (overshoot, &last_move)
                    && !lm.is_keyed
                {
                    let near_eased = eval_single_progress(&anim, 1.0 - lm.step, ctx);
                    if let Ok(near) = motion_path_at(start_pt, end_pt, Some(&geom_mp), near_eased) {
                        pose.x += overshoot_offset(
                            ov,
                            after,
                            end_pt.x - start_pt.x,
                            (pose.x - near.x) / (lm.step * duration),
                        );
                        pose.y += overshoot_offset(
                            ov,
                            after,
                            end_pt.y - start_pt.y,
                            (pose.y - near.y) / (lm.step * duration),
                        );
                    }
                }
                if only_keys.is_none_or(|ok| ok.contains(&"x")) {
                    target.insert("x".to_string(), json!(pose.x));
                }
                if only_keys.is_none_or(|ok| ok.contains(&"y")) {
                    target.insert("y".to_string(), json!(pose.y));
                }
                if aligns {
                    alignment = Some(pose.angle + mp.alignment_offset.unwrap_or(0.0));
                }
            }
        }

        record_resize_if_needed(
            &mut resizes,
            &anim,
            start,
            before_w,
            before_h,
            target,
            can_w,
            can_h,
            layer,
            layer_map,
            ordered,
            ctx,
            initial_states,
        );
        if let (Some(pv), Some(bm)) = (&mut pivots, before_mat)
            && layer.layer_type == LayerType::Text
            && let Some(ta) = anim.text_anchor
            && ta != TextUnit::Layer
        {
            pv.push(RecordedPivot {
                mode: ta,
                before: bm,
                after: map_layer_matrix(target),
            });
        }
    }

    if include_alignment && let Some(align) = alignment {
        let cur = target
            .get("rotation")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0);
        target.insert("rotation".to_string(), json!(cur + align));
    }
}

#[allow(clippy::too_many_arguments)]
fn record_resize_if_needed(
    resizes: &mut Option<&mut Vec<RecordedResize>>,
    anim: &TimedAnimation,
    start: f64,
    before_w: f64,
    before_h: f64,
    target: &Map<String, Value>,
    can_w: bool,
    can_h: bool,
    layer: &Layer,
    layer_map: &Map<String, Value>,
    ordered: &[OrderedAnim],
    ctx: &EvalContext<'_>,
    initial_states: &mut HashMap<usize, Map<String, Value>>,
) {
    let Some(list) = resizes else {
        return;
    };
    let Some(anchor) = anim.anchor else {
        return;
    };
    let after_w = target
        .get("width")
        .and_then(|v| v.as_f64())
        .unwrap_or(before_w);
    let after_h = target
        .get("height")
        .and_then(|v| v.as_f64())
        .unwrap_or(before_h);
    let dw = if can_w { after_w - before_w } else { 0.0 };
    let dh = if can_h { after_h - before_h } else { 0.0 };
    if dw == 0.0 && dh == 0.0 {
        return;
    }
    let mut tf = Map::new();
    tf.insert("rotation".into(), json!(layer.rotation));
    tf.insert("scaleX".into(), json!(layer.scale_x));
    tf.insert("scaleY".into(), json!(layer.scale_y));
    tf.insert("skewX".into(), json!(layer.skew_x));
    tf.insert("skewY".into(), json!(layer.skew_y.unwrap_or(0.0)));
    if let Some(anc) = layer.anchor {
        tf.insert("anchor".into(), json!(anc));
    }
    apply_operations(
        &mut tf,
        layer,
        layer_map,
        ordered,
        start,
        ctx,
        Some(&TRANSFORM_KEYS),
        true,
        initial_states,
        None,
        None,
    );
    list.push(RecordedResize {
        anchor,
        dw,
        dh,
        width_before: before_w,
        width_after: after_w,
        transform: tf,
    });
}

fn animation_touches_key(anim: &Animation, key: &str) -> bool {
    match anim {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            t.from.contains_key(key)
                || t.to.contains_key(key)
                || t.keys
                    .as_ref()
                    .is_some_and(|ks| ks.iter().any(|k| k.value.contains_key(key)))
        }
        _ => false,
    }
}

/// Computes the instantaneous incoming velocity `d(key)/dt` at `start` produced by
/// preceding animations `ordered[..index]` for continuous-velocity spring handoff.
#[allow(clippy::too_many_arguments)]
fn compute_incoming_velocity_at(
    layer: &Layer,
    layer_map: &Map<String, Value>,
    ordered: &[OrderedAnim],
    index: usize,
    start: f64,
    key: &str,
    ctx: &EvalContext<'_>,
) -> f64 {
    if index == 0 || !start.is_finite() || start <= 1e-5 {
        return 0.0;
    }
    let earlier: Vec<OrderedAnim> = ordered[..index]
        .iter()
        .filter(|item| item.animation.is_enabled() && animation_touches_key(&item.animation, key))
        .cloned()
        .collect();
    if earlier.is_empty() {
        return 0.0;
    }
    let dt = 1e-4_f64.min(start * 0.5);
    if dt <= 1e-9 {
        return 0.0;
    }
    let only = [key];
    let mut state_a = layer_map.clone();
    let mut inits_a = HashMap::new();
    apply_operations(
        &mut state_a,
        layer,
        layer_map,
        &earlier,
        start - dt,
        ctx,
        Some(&only),
        false,
        &mut inits_a,
        None,
        None,
    );
    let mut state_b = layer_map.clone();
    let mut inits_b = HashMap::new();
    apply_operations(
        &mut state_b,
        layer,
        layer_map,
        &earlier,
        start,
        ctx,
        Some(&only),
        false,
        &mut inits_b,
        None,
        None,
    );
    let (Some(va), Some(vb)) = (
        state_a.get(key).and_then(Value::as_f64),
        state_b.get(key).and_then(Value::as_f64),
    ) else {
        return 0.0;
    };
    let vel = (vb - va) / dt;
    if vel.is_finite() { vel } else { 0.0 }
}

fn compute_initial_state(
    layer: &Layer,
    layer_map: &Map<String, Value>,
    ordered: &[OrderedAnim],
    index: usize,
    start: f64,
    ctx: &EvalContext<'_>,
    initial_states: &mut HashMap<usize, Map<String, Value>>,
) -> Map<String, Value> {
    if let Some(cached) = initial_states.get(&index) {
        return cached.clone();
    }
    let mut state = layer_map.clone();
    let earlier: Vec<OrderedAnim> = ordered[..index]
        .iter()
        .filter(|item| item.animation.is_enabled())
        .cloned()
        .collect();
    apply_operations(
        &mut state,
        layer,
        layer_map,
        &earlier,
        start,
        ctx,
        None,
        false,
        initial_states,
        None,
        None,
    );
    initial_states.insert(index, state.clone());
    state
}

/// Resolves `fromCurrent: true` animations against earlier enabled operations at their staggered
/// start times.
pub fn resolve_initial_animations(
    layer: &Layer,
    ctx: &EvalContext<'_>,
) -> Result<Vec<Animation>, AnimError> {
    let styled = effective_box_style(layer);
    let layer_map = serde_json::to_value(&styled)?
        .as_object()
        .cloned()
        .unwrap_or_default();
    let flat = flatten_animations(&styled.animations, false)?;
    let ordered = ordered_animations(flat);
    let mut initial_states = HashMap::new();
    let mut resolved_by_id: HashMap<String, Animation> = HashMap::new();

    for index in 0..ordered.len() {
        let anim = &ordered[index].animation;
        if !uses_current_initial_value(anim) {
            continue;
        }
        if let Animation::Custom(t) = anim {
            let start = t.start + operation_stagger(t, ctx);
            let init = compute_initial_state(
                &styled,
                &layer_map,
                &ordered,
                index,
                start,
                ctx,
                &mut initial_states,
            );
            resolved_by_id.insert(
                t.id.clone(),
                Animation::Custom(with_resolved_from(t, &init)),
            );
        }
    }
    let mut by_orig = ordered;
    by_orig.sort_by_key(|item| item.index);
    Ok(by_orig
        .into_iter()
        .map(|item| {
            resolved_by_id
                .remove(item.animation.id())
                .unwrap_or(item.animation)
        })
        .collect())
}

fn range_rest_fill(
    ordered: &[OrderedAnim],
    layer_fill: &Value,
    range_fill: Option<&Value>,
) -> Vec<OrderedAnim> {
    let Some(rf) = range_fill else {
        return ordered.to_vec();
    };
    ordered
        .iter()
        .map(|item| {
            let mut next = item.clone();
            match &mut next.animation {
                Animation::In(t) => {
                    if t.to.get("fill") == Some(layer_fill) {
                        t.to.insert("fill".to_string(), rf.clone());
                    }
                }
                Animation::Out(t) if t.from.get("fill") == Some(layer_fill) => {
                    t.from.insert("fill".to_string(), rf.clone());
                }
                _ => {}
            }
            next
        })
        .collect()
}

/// Whether `layer` shows at scene `time`, without working out anything else about it.
pub fn layer_shows(layer: &Layer, time: f64, scene_end: Option<f64>) -> Result<bool, AnimError> {
    let playback = resolve_playback(layer, time);
    Ok(playback.visible
        && media_shown(layer, playback.time, scene_end)
        && shown_by(
            &visibility_operations(&layer.animations, true)?,
            playback.time,
        ))
}

/// Evaluates `layer` at scene `time` with context `ctx`.
pub fn evaluate_layer(layer: &Layer, time: f64, ctx: &EvalContext<'_>) -> Result<Layer, AnimError> {
    if !time.is_finite() {
        return Err(AnimError::InvalidParameter(
            "time must be a finite number".to_string(),
        ));
    }
    let unit_count = ctx.unit_count.max(1);
    if ctx.unit_index >= unit_count {
        return Err(AnimError::InvalidParameter(
            "unitIndex and unitCount must identify an available unit".to_string(),
        ));
    }
    let mut styled = effective_box_style(layer);
    let playback = resolve_playback(&styled, time);
    let pin_time = playback.scene.time;
    let clock = playback.time;

    let enabled = enabled_animations(&styled.animations)?;
    let visible = playback.visible
        && media_shown(&styled, clock, ctx.scene_end)
        && visible_by_operations(&enabled, clock);

    // Turning a layer into a map of values and back is most of a frame's work in a film of many
    // layers: one that nothing moves keeps the values it has.
    let moves = (enabled.iter()).any(|a| {
        matches!(
            a,
            Animation::In(_) | Animation::Out(_) | Animation::Custom(_)
        )
    });
    let mut target = Map::new();
    if moves {
        // The animations (with the code of their programs) go around the map, not through it.
        let animations = std::mem::take(&mut styled.animations);
        if let Value::Object(values) = serde_json::to_value(&styled)? {
            target = values;
        }
        styled.animations = animations;
        target.insert("visible".to_string(), Value::Bool(visible));
    }
    let layer_map = target.clone();

    let ordered = if moves {
        ordered_animations(enabled.clone())
    } else {
        Vec::new()
    };
    let mut initial_states = HashMap::new();
    let mut resizes = Vec::new();
    let mut pivots = Vec::new();

    apply_operations(
        &mut target,
        &styled,
        &layer_map,
        &ordered,
        clock,
        ctx,
        None,
        true,
        &mut initial_states,
        Some(&mut resizes),
        Some(&mut pivots),
    );

    // Styled text runs evaluate `fill` and `letterSpacing` with `rangeRestFill`.
    if moves
        && styled.layer_type == LayerType::Text
        && let Some(ranges) = &styled.text_style_ranges
        && !ranges.is_empty()
    {
        let layer_fill_val = layer_map.get("fill").cloned().unwrap_or(Value::Null);
        let mut evaluated_ranges: Vec<TextStyleRange> = Vec::with_capacity(ranges.len());
        for range in ranges {
            let mut style_map = serde_json::to_value(&range.style)?
                .as_object()
                .cloned()
                .unwrap_or_default();
            let mut keys: Vec<&str> = Vec::new();
            if style_map.contains_key("fill") {
                keys.push("fill");
            }
            if style_map.contains_key("letterSpacing") {
                keys.push("letterSpacing");
            }
            if keys.is_empty() {
                evaluated_ranges.push(range.clone());
                continue;
            }
            let mut styled_map = layer_map.clone();
            for (k, v) in &style_map {
                styled_map.insert(k.clone(), v.clone());
            }
            let range_ordered = range_rest_fill(&ordered, &layer_fill_val, style_map.get("fill"));
            let mut range_inits = HashMap::new();
            apply_operations(
                &mut style_map,
                &styled,
                &styled_map,
                &range_ordered,
                clock,
                ctx,
                Some(&keys),
                true,
                &mut range_inits,
                None,
                None,
            );
            let mut next_range = range.clone();
            if let Ok(next_style) = serde_json::from_value(Value::Object(style_map)) {
                next_range.style = next_style;
            }
            evaluated_ranges.push(next_range);
        }
        target.insert(
            "textStyleRanges".to_string(),
            serde_json::to_value(&evaluated_ranges)?,
        );
    }

    let mut evaluated: Layer = if moves {
        serde_json::from_value(Value::Object(target))?
    } else {
        Layer {
            visible,
            ..styled.clone()
        }
    };
    if moves {
        evaluated.animations.clone_from(&styled.animations);
    }

    // Sync animated variable-font axis channels (`fontWght`, `fontWdth`, `fontOpsz`, `fontSlnt`)
    // into `evaluated.axes` (and `font_weight` for `fontWght`) so `kino-text` applies real
    // OpenType variation coordinates per frame and per unit.
    if styled.layer_type == LayerType::Text {
        let mut has_animated_axes = enabled.iter().any(|a| {
            matches!(
                a,
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t)
                    if t.from.keys().chain(t.to.keys()).any(|k| {
                        k == "axes" || VARIABLE_FONT_AXIS_CHANNELS.contains(&k.as_str())
                    })
            )
        });
        for prop in VARIABLE_FONT_AXIS_CHANNELS {
            if let Some(raw) = evaluated.extra.get(prop).and_then(Value::as_f64)
                && raw.is_finite()
                && let Some(tag) = variable_font_axis_tag(prop)
            {
                let clamped = if let Some((lo, hi)) = variable_font_axis_bounds(prop) {
                    raw.clamp(lo, hi)
                } else {
                    raw
                };
                evaluated
                    .axes
                    .get_or_insert_with(BTreeMap::new)
                    .insert(tag.to_string(), clamped);
                if prop == "fontWght" {
                    evaluated.font_weight = clamped;
                }
                has_animated_axes = true;
            }
        }
        if has_animated_axes {
            evaluated
                .extra
                .insert("_animatedAxes".to_string(), Value::Bool(true));
        }
        if let Some(off) = evaluated
            .extra
            .get("textPathOffset")
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            && let Some(ref mut tp) = evaluated.text_path
        {
            tp.offset = off.clamp(-10.0, 10.0);
        }
    }

    // Sync flat animated camera channels (`panDeg`, `tiltDeg`, `rollDeg`, `fovDeg`, etc.)
    // into `evaluated.camera` (`CameraSpec`).
    if styled.layer_type == LayerType::Camera {
        let cam = evaluated.camera.get_or_insert_with(CameraSpec::default);
        let read_extra = |key: &str| {
            evaluated
                .extra
                .get(key)
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
        };
        if let Some(v) = read_extra("panDeg") {
            cam.pan_deg = v.clamp(-360.0, 360.0);
        }
        if let Some(v) = read_extra("tiltDeg") {
            cam.tilt_deg = v.clamp(-180.0, 180.0);
        }
        if let Some(v) = read_extra("rollDeg") {
            cam.roll_deg = v.clamp(-360.0, 360.0);
        }
        if let Some(v) = read_extra("fovDeg") {
            cam.fov_deg = v.clamp(5.0, 150.0);
        }
        if let Some(v) = read_extra("focalLengthMm") {
            cam.focal_length_mm = v.clamp(8.0, 400.0);
        }
        if let Some(v) = read_extra("focusDistance") {
            cam.focus_distance = v.clamp(-100_000.0, 100_000.0);
        }
        if let Some(v) = read_extra("apertureFstop") {
            cam.aperture_fstop = v.clamp(0.7, 32.0);
        }
        if let Some(v) = read_extra("dofStrength") {
            cam.dof_strength = v.clamp(0.0, 1.0);
        }
        if let Some(v) = read_extra("handheldShake") {
            cam.handheld_shake = v.clamp(0.0, 1.0);
        }
        if let Some(v) = read_extra("handheldFreqHz") {
            cam.handheld_freq_hz = v.clamp(0.0, 20.0);
        }
    }

    if let Some(stand) = evaluated.stand.as_mut() {
        for name in StandSpec::CHANNELS {
            if let Some(now) = evaluated.extra.get(name).and_then(Value::as_f64)
                && now.is_finite()
                && let Some((value, [least, most])) = stand.channel(name)
            {
                *value = now.clamp(least, most);
            }
        }
    }

    // Auto-height text reflow height delta for resize anchor shifts.
    if styled.layer_type == LayerType::Text
        && styled.text_resize == TextResize::Height
        && !resizes.is_empty()
        && let Some(reg) = ctx.fonts
    {
        let mut total_dh = 0.0;
        for r in &mut resizes {
            let mut before_l = evaluated.clone();
            before_l.width = r.width_before;
            let mut after_l = evaluated.clone();
            after_l.width = r.width_after;
            let h_before = layout_text(&layer_to_text_style(&before_l), reg)
                .map(|l| l.height)
                .unwrap_or(0.0);
            let h_after = layout_text(&layer_to_text_style(&after_l), reg)
                .map(|l| l.height)
                .unwrap_or(0.0);
            r.dh = h_after - h_before;
            total_dh += r.dh;
        }
        if total_dh != 0.0 {
            evaluated.height += total_dh;
        }
    }

    // Apply Resize anchor shifts.
    if !resizes.is_empty() {
        let mut sx_total = 0.0;
        let mut sy_total = 0.0;
        for r in &resizes {
            let num = |k: &str, fb: f64| r.transform.get(k).and_then(|v| v.as_f64()).unwrap_or(fb);
            let pivot_anc = r
                .transform
                .get("anchor")
                .and_then(|v| v.as_array())
                .and_then(|a| {
                    if a.len() == 2 {
                        Some([a[0].as_f64()?, a[1].as_f64()?])
                    } else {
                        None
                    }
                });
            let (dx, dy) = resize_anchor_shift(
                r.anchor,
                r.dw,
                r.dh,
                num("rotation", 0.0),
                num("scaleX", 1.0),
                num("scaleY", 1.0),
                num("skewX", 0.0),
                num("skewY", 0.0),
                pivot_anc,
            );
            sx_total += dx;
            sy_total += dy;
        }
        evaluated.x += sx_total;
        evaluated.y += sy_total;
    }

    // Per-unit text pivot shifts.
    if !pivots.is_empty()
        && let Some(bounds_map) = &ctx.text_unit_bounds
    {
        let measured_w = if let Some(reg) = ctx.fonts {
            let style = layer_to_text_style(&evaluated);
            layout_text(&style, reg)
                .map(|l| {
                    let r = resize_text_box(evaluated.x, evaluated.y, &style, &l);
                    (r.width, r.height)
                })
                .unwrap_or((evaluated.width, evaluated.height))
        } else {
            (evaluated.width, evaluated.height)
        };
        let (px, py) = pivot_of(measured_w.0, measured_w.1, evaluated.anchor);
        for p in &pivots {
            if let Some(b) = bounds_map.get(&p.mode) {
                let dx = b.x + b.width / 2.0 - px;
                let dy = b.y + b.height / 2.0 - py;
                evaluated.x +=
                    (p.before.0[0] - p.after.0[0]) * dx + (p.before.0[2] - p.after.0[2]) * dy;
                evaluated.y +=
                    (p.before.0[1] - p.after.0[1]) * dx + (p.before.0[3] - p.after.0[3]) * dy;
            }
        }
    }

    // Per-unit text loop.
    if styled.layer_type == LayerType::Text
        && let (Some(text_loop), Some(groups)) = (&styled.text_loop, &ctx.unit_groups)
    {
        let loop_unit = text_loop_unit(text_loop);
        if let Some(group) = groups.get(&loop_unit) {
            let mut from = f64::NEG_INFINITY;
            let mut to = f64::INFINITY;
            for anim in &enabled {
                match anim {
                    Animation::In(t) => {
                        let begin = t.start + operation_stagger(t, ctx);
                        from = from.max(begin + t.duration);
                    }
                    Animation::Out(t) => {
                        let begin = t.start + operation_stagger(t, ctx);
                        to = to.min(begin);
                    }
                    _ => {}
                }
            }
            let offset = text_loop_offset(text_loop, group.index, clock, from, to);
            if offset.x != 0.0 || offset.y != 0.0 || offset.rotation != 0.0 || offset.scale != 1.0 {
                let before = layer_matrix(&LayerTransform {
                    x: evaluated.x,
                    y: evaluated.y,
                    width: evaluated.width,
                    height: evaluated.height,
                    rotation: evaluated.rotation,
                    scale_x: evaluated.scale_x,
                    scale_y: evaluated.scale_y,
                    skew_x: evaluated.skew_x,
                    skew_y: evaluated.skew_y.unwrap_or(0.0),
                    anchor: evaluated.anchor,
                });
                if offset.rotation != 0.0 || offset.scale != 1.0 {
                    evaluated.rotation += offset.rotation;
                    evaluated.scale_x *= offset.scale;
                    evaluated.scale_y *= offset.scale;
                    if let Some(b) = ctx
                        .text_unit_bounds
                        .as_ref()
                        .and_then(|m| m.get(&loop_unit))
                    {
                        let after = layer_matrix(&LayerTransform {
                            x: evaluated.x,
                            y: evaluated.y,
                            width: evaluated.width,
                            height: evaluated.height,
                            rotation: evaluated.rotation,
                            scale_x: evaluated.scale_x,
                            scale_y: evaluated.scale_y,
                            skew_x: evaluated.skew_x,
                            skew_y: evaluated.skew_y.unwrap_or(0.0),
                            anchor: evaluated.anchor,
                        });
                        let (px, py) =
                            pivot_of(evaluated.width, evaluated.height, evaluated.anchor);
                        let dx = b.x + b.width / 2.0 - px;
                        let dy = b.y + b.height / 2.0 - py;
                        evaluated.x +=
                            (before.0[0] - after.0[0]) * dx + (before.0[2] - after.0[2]) * dy;
                        evaluated.y +=
                            (before.0[1] - after.0[1]) * dx + (before.0[3] - after.0[3]) * dy;
                    }
                }
                evaluated.x += before.0[0] * offset.x + before.0[2] * offset.y;
                evaluated.y += before.0[1] * offset.x + before.0[3] * offset.y;
            }
        }
    }

    // Tracked pin is ALWAYS applied LAST, using scene `pin_time`.
    if styled.pin.is_some() {
        apply_pin(&mut evaluated, &styled, pin_time);
    }

    Ok(evaluated)
}

/// Parsed configuration for subtle, safe-clamped `scene.drift` hold motion on hero media layers.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneDriftConfig {
    /// Peak scale delta (clamped to `0.0..=0.06`).
    pub scale_amount: f64,
    /// Peak horizontal pan fraction of frame width (clamped to `0.0..=0.02`).
    pub pan_frac: f64,
    /// Explicit direction (`"in"`, `"out"`, `"pan-left"`, `"pan-right"`, `"auto"`).
    pub direction: SceneDriftDirection,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SceneDriftDirection {
    Auto,
    In,
    Out,
    PanLeft,
    PanRight,
}

fn scene_has_reduced_motion(scene: &Scene) -> bool {
    scene
        .extra
        .get("reducedMotion")
        .or_else(|| scene.extra.get("reduced_motion"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
}

/// Parses `scene.drift` into a safe-clamped `SceneDriftConfig`, returning `None` when disabled
/// or when `reducedMotion` is set on the scene or drift object.
pub fn parse_scene_drift(scene: &Scene) -> Option<SceneDriftConfig> {
    if scene_has_reduced_motion(scene) {
        return None;
    }
    let raw = scene.drift.as_ref()?;
    match raw {
        Value::Null | Value::Bool(false) => None,
        Value::Bool(true) => Some(SceneDriftConfig {
            scale_amount: 0.03,
            pan_frac: 0.01,
            direction: SceneDriftDirection::Auto,
        }),
        Value::Number(n) => {
            let amt = n.as_f64().unwrap_or(0.0).clamp(0.0, 0.06);
            if amt <= 1e-6 {
                return None;
            }
            Some(SceneDriftConfig {
                scale_amount: amt,
                pan_frac: (amt * 0.35).min(0.02),
                direction: SceneDriftDirection::Auto,
            })
        }
        Value::Object(obj) => {
            if obj.get("enabled").and_then(Value::as_bool) == Some(false) {
                return None;
            }
            if obj
                .get("reducedMotion")
                .or_else(|| obj.get("reduced_motion"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                return None;
            }
            let amt = obj
                .get("amount")
                .or_else(|| obj.get("scale"))
                .and_then(Value::as_f64)
                .unwrap_or(0.03)
                .clamp(0.0, 0.06);
            let pan = obj
                .get("pan")
                .or_else(|| obj.get("panFrac"))
                .and_then(Value::as_f64)
                .unwrap_or((amt * 0.35).min(0.02))
                .clamp(0.0, 0.02);
            if amt <= 1e-6 && pan <= 1e-6 {
                return None;
            }
            let dir = match obj.get("direction").and_then(Value::as_str) {
                Some("in") => SceneDriftDirection::In,
                Some("out") => SceneDriftDirection::Out,
                Some("pan-left") => SceneDriftDirection::PanLeft,
                Some("pan-right") => SceneDriftDirection::PanRight,
                _ => SceneDriftDirection::Auto,
            };
            Some(SceneDriftConfig {
                scale_amount: amt,
                pan_frac: pan,
                direction: dir,
            })
        }
        _ => None,
    }
}

fn is_ui_or_text_role(layer: &Layer) -> bool {
    if let Some(role) = layer.role {
        return matches!(
            role,
            kino_schema::LayerRole::Ui
                | kino_schema::LayerRole::Logo
                | kino_schema::LayerRole::Cta
                | kino_schema::LayerRole::Label
                | kino_schema::LayerRole::Caption
                | kino_schema::LayerRole::Headline
                | kino_schema::LayerRole::Subhead
                | kino_schema::LayerRole::Body
        );
    }
    let Some(role) = layer.extra.get("role").and_then(Value::as_str) else {
        return false;
    };
    matches!(
        role.to_ascii_lowercase().as_str(),
        "ui" | "card"
            | "logo"
            | "icon"
            | "button"
            | "badge"
            | "screen"
            | "caption"
            | "text"
            | "headline"
            | "subhead"
            | "body"
            | "cta"
            | "label"
    )
}

fn has_transform_or_drift_animation(layer: &Layer) -> bool {
    layer.animations.iter().any(|a| {
        if a.id().contains("drift") || a.name().to_ascii_lowercase().contains("drift") {
            return true;
        }
        match a {
            Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t
                .from
                .keys()
                .chain(t.to.keys())
                .any(|k| matches!(k.as_str(), "scaleX" | "scaleY" | "x" | "y" | "rotation")),
            _ => false,
        }
    })
}

/// Applies subtle, safe-clamped `scene.drift` hold motion to a single evaluated layer.
/// Only affects visible, large non-UI/non-text `Image`/`Video` layers without explicit
/// transform animations or scripted moves. Skipped completely when `reduced_motion` is true.
pub fn apply_scene_drift(
    layer: &mut Layer,
    scene: &Scene,
    layer_index: usize,
    time: f64,
    reduced_motion: bool,
) {
    if reduced_motion || !time.is_finite() {
        return;
    }
    let Some(cfg) = parse_scene_drift(scene) else {
        return;
    };
    // Strictly non-UI / non-text media layers only.
    if !matches!(layer.layer_type, LayerType::Image | LayerType::Video)
        || layer.recording.is_some()
        || layer.move_ref.is_some()
        || is_ui_or_text_role(layer)
        || has_transform_or_drift_animation(layer)
        || !layer.visible
        || layer.opacity <= 0.0
    {
        return;
    }
    // Skip tiny thumbnails/stickers; hold drift is for full or hero media frames.
    if layer.width < scene.width * 0.45 || layer.height < scene.height * 0.45 {
        return;
    }
    let t_norm = if scene.duration > 0.0 && scene.duration.is_finite() {
        (time / scene.duration).clamp(0.0, 1.0)
    } else {
        0.0
    };
    // Smoothstep hold curve: gentle start and settle, never jerky or pulsing.
    let ease = t_norm * t_norm * (3.0 - 2.0 * t_norm);
    let dir = match cfg.direction {
        SceneDriftDirection::Auto => {
            if layer_index.is_multiple_of(2) {
                SceneDriftDirection::In
            } else {
                SceneDriftDirection::Out
            }
        }
        other => other,
    };

    let (scale_factor, pan_sign) = match dir {
        SceneDriftDirection::In => (1.0 + cfg.scale_amount * ease, 0.0),
        SceneDriftDirection::Out => (1.0 + cfg.scale_amount * (1.0 - ease), 0.0),
        SceneDriftDirection::PanLeft => (1.0 + cfg.scale_amount.max(cfg.pan_frac * 2.2), -1.0),
        SceneDriftDirection::PanRight => (1.0 + cfg.scale_amount.max(cfg.pan_frac * 2.2), 1.0),
        SceneDriftDirection::Auto => (1.0 + cfg.scale_amount * ease, 0.0),
    };

    let orig_w = layer.width;
    let orig_h = layer.height;
    let new_sx = layer.scale_x * scale_factor;
    let new_sy = layer.scale_y * scale_factor;
    let extra_w = orig_w * (scale_factor - 1.0);
    let extra_h = orig_h * (scale_factor - 1.0);

    // Keep centered when zooming so no background gap opens.
    let mut dx = -extra_w * 0.5;
    let dy = -extra_h * 0.5;
    if pan_sign != 0.0 {
        let max_pan = (extra_w * 0.45).min(scene.width * cfg.pan_frac);
        dx += pan_sign * max_pan * (ease - 0.5) * 2.0;
    }

    // Clamp position so scaled media still covers its original frame footprint.
    let min_dx = -extra_w;
    dx = dx.clamp(min_dx, 0.0);

    layer.x += dx;
    layer.y += dy;
    layer.scale_x = new_sx;
    layer.scale_y = new_sy;
}

/// Evaluates all layers of `scene` at `time`,
/// applying subtle `scene.drift` hold motion to eligible media layers when enabled.
pub fn evaluate_scene(scene: &Scene, time: f64) -> Result<Scene, AnimError> {
    evaluate_scene_with_reduced_motion(scene, time, false)
}

/// Evaluates all layers of `scene` at `time` with an explicit `reduced_motion` override.
pub fn evaluate_scene_with_reduced_motion(
    scene: &Scene,
    time: f64,
    reduced_motion: bool,
) -> Result<Scene, AnimError> {
    if !time.is_finite() {
        return Err(AnimError::InvalidParameter(
            "time must be a finite number".to_string(),
        ));
    }
    let unit_count = scene.layers.len().max(1);
    let mut evaluated = scene.clone();
    let mut layers = Vec::with_capacity(scene.layers.len());
    for (unit_index, layer) in scene.layers.iter().enumerate() {
        let ctx = EvalContext {
            unit_index,
            unit_count,
            unit: Some(TextUnit::Layer),
            unit_groups: None,
            text_unit_bounds: None,
            fonts: None,
            scene_end: Some(scene.duration),
        };
        let mut state = evaluate_layer(layer, time, &ctx)?;
        apply_scene_drift(&mut state, scene, unit_index, time, reduced_motion);
        layers.push(state);
    }
    evaluated.layers = layers;
    Ok(evaluated)
}

// ---- Scene background & finish ----

/// Builds the synthetic rectangle layer representing `scene`'s background paint.
pub fn background_layer(scene: &Scene) -> Layer {
    let mut layer = create_layer_with_id(LayerType::Rectangle, BACKGROUND_OWNER_ID);
    layer.name = "Background".to_string();
    layer.x = 0.0;
    layer.y = 0.0;
    layer.width = scene.width;
    layer.height = scene.height;
    layer.fill = scene.background.clone();
    layer.fill_enabled = scene.background_enabled;
    layer.animations = scene.background_animations.clone();
    layer
}

/// Evaluates the scene background paint at `time` (`None` when disabled).
pub fn evaluate_scene_background(scene: &Scene, time: f64) -> Result<Option<Paint>, AnimError> {
    background_paint_at(scene, time, false)
}

pub fn background_paint_at(
    scene: &Scene,
    time: f64,
    design: bool,
) -> Result<Option<Paint>, AnimError> {
    if !scene.background_enabled {
        return Ok(None);
    }
    if design || scene.background_animations.is_empty() {
        return Ok(Some(scene.background.clone()));
    }
    let bg = background_layer(scene);
    let time = crate::bend::background_bend(scene).map_or(time, |bend| {
        crate::bend::Bent::straight(time).by(&bend.knots).time
    });
    let eval = evaluate_layer(&bg, time, &EvalContext::layer_default())?;
    Ok(Some(eval.fill))
}

/// Computes each letterbox bar's height in scene pixels.
pub fn letterbox_bar(width: f64, height: f64, ratio: Option<f64>) -> f64 {
    let Some(r) = ratio else {
        return 0.0;
    };
    if r.is_nan() || r <= 0.0 {
        return 0.0;
    }
    let bar = (height - width / r) / 2.0;
    if bar >= 0.5 {
        (bar * 100.0).round() / 100.0
    } else {
        0.0
    }
}

fn finish_fx(id: &str, effect: &str, to: BTreeMap<String, Value>, duration: f64) -> Animation {
    Animation::Effect(EffectAnimation {
        id: format!("kino-finish-{id}-fx"),
        name: format!("Finish {effect}"),
        effect: effect.to_string(),
        start: 0.0,
        duration,
        easing: EasingSpec::Named("linear".to_string()),
        intensity: None,
        from: None,
        to,
        code: None,
        inputs: BTreeMap::new(),
        data: BTreeMap::new(),
        models: BTreeMap::new(),
        keep_still: Some(KeepStill::Both),
        behavior: None,
        peak: None,
        return_duration: None,
        enabled: None,
        extra: BTreeMap::new(),
    })
}

fn finish_plate(part: &str, scene: &Scene) -> Layer {
    let mut layer = create_layer_with_id(LayerType::Rectangle, format!("kino-finish-{part}"));
    layer.name = format!("Finish {part}");
    layer.x = 0.0;
    layer.y = 0.0;
    layer.width = scene.width;
    layer.height = scene.height;
    layer.radius = 0.0;
    layer.locked = true;
    layer
}

/// Generates synthetic finish and letterbox overlay layers bottom-to-top.
pub fn scene_finish_layers(scene: &Scene) -> Vec<Layer> {
    let duration = if scene.duration.is_finite() && scene.duration > 0.0 {
        scene.duration
    } else {
        1.0
    };
    let mut layers = Vec::new();
    if let Some(finish) = &scene.finish {
        if let Some(soften) = finish.soften.filter(|&v| v > 0.0) {
            let mut l = finish_plate("soften", scene);
            l.fill_enabled = false;
            l.blend_mode = "lighten".to_string();
            l.opacity = (soften * 1.6).clamp(0.0, 1.0);
            l.background_blur = Some(kino_schema::BackgroundBlur {
                enabled: true,
                radius: (scene.height * 0.006).round().clamp(1.0, 100.0),
                blend: 100.0,
            });
            layers.push(l);
        }
        if let Some(haze) = finish.haze.filter(|&v| v > 0.0) {
            let mut l = finish_plate("haze", scene);
            l.fill_enabled = false;
            l.blend_mode = "screen".to_string();
            l.opacity = haze.clamp(0.0, 1.0);
            l.background_blur = Some(kino_schema::BackgroundBlur {
                enabled: true,
                radius: (scene.height * 0.03).round().clamp(2.0, 100.0),
                blend: 100.0,
            });
            l.animations = vec![
                finish_fx(
                    "haze-curve",
                    "curves",
                    BTreeMap::from([(
                        "master".to_string(),
                        json!([[0.0, 0.05], [0.45, 0.12], [1.0, 0.62]]),
                    )]),
                    duration,
                ),
                finish_fx(
                    "haze-tint",
                    "color-wheels",
                    BTreeMap::from([
                        ("gainBlue".to_string(), json!(-0.12)),
                        ("gainGreen".to_string(), json!(-0.04)),
                    ]),
                    duration,
                ),
            ];
            layers.push(l);
        }
        if let Some(lift) = finish.black_lift.filter(|&v| v > 0.0) {
            let byte = (lift.clamp(0.0, 1.0) * 255.0).round() as u8;
            let mut l = finish_plate("lift", scene);
            l.fill = Paint::Solid(format!("#{byte:02X}{byte:02X}{byte:02X}"));
            l.blend_mode = "screen".to_string();
            layers.push(l);
        }
        if let Some(halation) = finish.halation.filter(|&v| v > 0.0) {
            let radius = (scene.height * 0.012).round().clamp(2.0, 100.0);
            let mut l = finish_plate("halation", scene);
            l.fill_enabled = false;
            l.blend_mode = "screen".to_string();
            l.opacity = (halation * 2.0).clamp(0.0, 1.0);
            l.background_blur = Some(kino_schema::BackgroundBlur {
                enabled: true,
                radius,
                blend: 100.0,
            });
            l.animations = vec![
                finish_fx(
                    "halation-curve",
                    "curves",
                    BTreeMap::from([(
                        "master".to_string(),
                        json!([[0.0, 0.0], [0.55, 0.0], [1.0, 1.0]]),
                    )]),
                    duration,
                ),
                finish_fx(
                    "halation-tint",
                    "color-wheels",
                    BTreeMap::from([
                        ("gainGreen".to_string(), json!(-0.55)),
                        ("gainBlue".to_string(), json!(-0.85)),
                    ]),
                    duration,
                ),
            ];
            layers.push(l);
        }
        if let Some(vignette) = finish.vignette.filter(|&v| v > 0.0) {
            let mut l = finish_plate("vignette", scene);
            l.fill = Paint::Solid("#FFFFFF".to_string());
            l.blend_mode = "multiply".to_string();
            l.animations = vec![finish_fx(
                "vignette",
                "vignette",
                BTreeMap::from([
                    ("amount".to_string(), json!(vignette)),
                    ("midpoint".to_string(), json!(0.45)),
                    ("feather".to_string(), json!(0.7)),
                    ("color".to_string(), json!("#000000")),
                ]),
                duration,
            )];
            layers.push(l);
        }
        if let Some(grain) = finish.grain.filter(|&v| v > 0.0) {
            let mut l = finish_plate("grain", scene);
            l.fill = Paint::Solid("#808080".to_string());
            l.blend_mode = "hard-light".to_string();
            l.animations = vec![finish_fx(
                "grain",
                "grain",
                BTreeMap::from([
                    ("amount".to_string(), json!(grain)),
                    (
                        "size".to_string(),
                        json!((1.5 * scene.height / 1080.0).clamp(0.5, 8.0)),
                    ),
                    ("monochrome".to_string(), json!(true)),
                    ("animated".to_string(), json!(true)),
                ]),
                duration,
            )];
            layers.push(l);
        }
    }
    let bar = letterbox_bar(scene.width, scene.height, scene.letterbox);
    if bar > 0.0 {
        let mut top = finish_plate("bar-top", scene);
        top.height = bar;
        top.fill = Paint::Solid("#000000".to_string());
        layers.push(top);

        let mut bottom = finish_plate("bar-bottom", scene);
        bottom.y = scene.height - bar;
        bottom.height = bar;
        bottom.fill = Paint::Solid("#000000".to_string());
        layers.push(bottom);
    }
    layers
}

/// Returns `scene` with finish/letterbox plates inserted and `aboveLetterbox` root layers lifted.
pub fn with_scene_finish(scene: &Scene) -> Scene {
    if scene.finish.is_none() && scene.letterbox.is_none() {
        return scene.clone();
    }
    let added = scene_finish_layers(scene);
    if added.is_empty() {
        return scene.clone();
    }
    let mut rest = Vec::with_capacity(scene.layers.len());
    let mut lifted = Vec::new();
    for layer in &scene.layers {
        if layer.above_letterbox == Some(true) && layer.parent_id.is_none() && !layer.is_mask {
            lifted.push(layer.clone());
        } else {
            rest.push(layer.clone());
        }
    }
    rest.extend(added);
    rest.extend(lifted);
    let mut out = scene.clone();
    out.layers = rest;
    out
}

// ---- Sound & speed channel samplers ----

fn animates_sound_key(layer: &Layer, key: &str) -> bool {
    if !matches!(layer.layer_type, LayerType::Video | LayerType::Audio) {
        return false;
    }
    let Ok(enabled) = enabled_animations(&layer.animations) else {
        return false;
    };
    enabled.iter().any(|a| match a {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            t.from.contains_key(key) || t.to.contains_key(key)
        }
        _ => false,
    })
}

pub fn animates_volume(layer: &Layer) -> bool {
    animates_sound_key(layer, "volume")
}

/// Layer volume in `0.0..=MAX_VOLUME` at scene `time` (with equal-power fades to/from 0).
pub fn volume_at(layer: &Layer, time: f64) -> f64 {
    let base = if layer.volume.is_finite() {
        layer.volume
    } else {
        1.0
    };
    if !animates_volume(layer) {
        return base.clamp(0.0, MAX_VOLUME);
    }
    let Ok(enabled) = enabled_animations(&layer.animations) else {
        return base.clamp(0.0, MAX_VOLUME);
    };
    let ordered = ordered_animations(enabled);
    let mut state = Map::new();
    state.insert("volume".to_string(), json!(base));
    let layer_map = state.clone();
    let mut inits = HashMap::new();
    apply_operations(
        &mut state,
        layer,
        &layer_map,
        &ordered,
        resolve_sound(layer, time),
        &EvalContext::layer_default(),
        Some(&["volume"]),
        true,
        &mut inits,
        None,
        None,
    );
    state
        .get("volume")
        .and_then(|v| v.as_f64())
        .unwrap_or(base)
        .clamp(0.0, MAX_VOLUME)
}

fn filter_cutoff_at(
    layer: &Layer,
    key: &str,
    rest_hz: f64,
    time: f64,
    is_open: impl Fn(f64) -> bool,
) -> f64 {
    let cutoff = |hz: f64| {
        if is_open(hz) || hz.is_nan() || hz <= 0.0 {
            0.0
        } else {
            hz.clamp(20.0, 20_000.0)
        }
    };
    if !animates_sound_key(layer, key) {
        return cutoff(rest_hz);
    }
    let Ok(enabled) = enabled_animations(&layer.animations) else {
        return cutoff(rest_hz);
    };
    let to_octaves = |map: &BTreeMap<String, Value>| -> BTreeMap<String, Value> {
        let mut out = map.clone();
        if let Some(hz) = out.get(key).and_then(|v| v.as_f64()) {
            out.insert(key.to_string(), json!(hz.log2()));
        }
        out
    };
    let octave_anims: Vec<Animation> = enabled
        .into_iter()
        .map(|anim| match anim {
            Animation::In(mut t) => {
                t.from = to_octaves(&t.from);
                t.to = to_octaves(&t.to);
                if let Some(ks) = &mut t.keys {
                    for k in ks {
                        k.value = to_octaves(&k.value);
                    }
                }
                Animation::In(t)
            }
            Animation::Out(mut t) => {
                t.from = to_octaves(&t.from);
                t.to = to_octaves(&t.to);
                if let Some(ks) = &mut t.keys {
                    for k in ks {
                        k.value = to_octaves(&k.value);
                    }
                }
                Animation::Out(t)
            }
            Animation::Custom(mut t) => {
                t.from = to_octaves(&t.from);
                t.to = to_octaves(&t.to);
                if let Some(ks) = &mut t.keys {
                    for k in ks {
                        k.value = to_octaves(&k.value);
                    }
                }
                Animation::Custom(t)
            }
            other => other,
        })
        .collect();
    let ordered = ordered_animations(octave_anims);
    let rest_oct = rest_hz.log2();
    let mut state = Map::new();
    state.insert(key.to_string(), json!(rest_oct));
    let layer_map = state.clone();
    let mut inits = HashMap::new();
    apply_operations(
        &mut state,
        layer,
        &layer_map,
        &ordered,
        resolve_sound(layer, time),
        &EvalContext::layer_default(),
        Some(&[key]),
        true,
        &mut inits,
        None,
        None,
    );
    let oct = state.get(key).and_then(|v| v.as_f64()).unwrap_or(rest_oct);
    cutoff(2.0_f64.powf(oct))
}

pub fn animates_lowpass(layer: &Layer) -> bool {
    animates_sound_key(layer, "lowpass")
}

/// Low-pass cutoff frequency in Hz at scene `time` (`0.0` when off/open), interpolated in octaves (`log2(Hz)`).
pub fn lowpass_at(layer: &Layer, time: f64) -> f64 {
    let rest = match layer.lowpass {
        Some(hz) if hz > 0.0 => hz.max(LOWPASS_MIN),
        _ => LOWPASS_OPEN,
    };
    filter_cutoff_at(layer, "lowpass", rest, time, |hz| hz >= LOWPASS_OPEN - 0.5)
}

pub fn animates_highpass(layer: &Layer) -> bool {
    animates_sound_key(layer, "highpass")
}

/// High-pass cutoff frequency in Hz at scene `time` (`0.0` when off/open), interpolated in octaves (`log2(Hz)`).
pub fn highpass_at(layer: &Layer, time: f64) -> f64 {
    let rest = match layer.highpass {
        Some(hz) if hz > 0.0 => hz.clamp(HIGHPASS_MIN, HIGHPASS_MAX),
        _ => HIGHPASS_OPEN,
    };
    filter_cutoff_at(layer, "highpass", rest, time, |hz| {
        hz <= HIGHPASS_OPEN + 0.5
    })
}

/// Enabled animations on `layer` that modify `"speed"`.
pub fn speed_animations(layer: &Layer) -> Vec<Animation> {
    if !matches!(
        layer.layer_type,
        LayerType::Video | LayerType::Audio | LayerType::Image
    ) {
        return Vec::new();
    }
    let Ok(enabled) = enabled_animations(&layer.animations) else {
        return Vec::new();
    };
    enabled
        .into_iter()
        .filter(|a| match a {
            Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                t.from.contains_key("speed") || t.to.contains_key("speed")
            }
            _ => false,
        })
        .collect()
}

pub fn animates_speed(layer: &Layer) -> bool {
    names_key(&layer.animations, "speed") && !speed_animations(layer).is_empty()
}

/// Whether any animation here names `key`, read in place: most clips have none, and copying a
/// layer's animations (with the code of its programs) to find that out is the slow part.
fn names_key(animations: &[Animation], key: &str) -> bool {
    animations.iter().any(|a| match a {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            t.from.contains_key(key) || t.to.contains_key(key)
        }
        Animation::Composed(group) => names_key(&group.animations, key),
        _ => false,
    })
}

/// Evaluates clip speed in `0.0..=MAX_MEDIA_SPEED` at layer clock `time`.
pub fn speed_at(layer: &Layer, time: f64) -> f64 {
    SpeedCurve::new(layer).at(layer, time)
}

/// `speed_at` for many times on one layer: sorts the layer's animations once.
pub(crate) struct SpeedCurve {
    rest: f64,
    ordered: Option<Vec<OrderedAnim>>,
}

impl SpeedCurve {
    pub(crate) fn new(layer: &Layer) -> Self {
        let rest = layer
            .media_speed
            .filter(|v| v.is_finite())
            .unwrap_or(1.0)
            .clamp(0.0, MAX_MEDIA_SPEED);
        let ordered = if animates_speed(layer) {
            enabled_animations(&layer.animations)
                .ok()
                .map(ordered_animations)
        } else {
            None
        };
        Self { rest, ordered }
    }

    pub(crate) fn at(&self, layer: &Layer, time: f64) -> f64 {
        let rest = self.rest;
        let Some(ordered) = &self.ordered else {
            return rest;
        };
        let mut state = Map::new();
        state.insert("speed".to_string(), json!(rest));
        let layer_map = state.clone();
        let mut inits = HashMap::new();
        apply_operations(
            &mut state,
            layer,
            &layer_map,
            ordered,
            time,
            &EvalContext::layer_default(),
            Some(&["speed"]),
            true,
            &mut inits,
            None,
            None,
        );
        state
            .get("speed")
            .and_then(|v| v.as_f64())
            .unwrap_or(rest)
            .clamp(0.0, MAX_MEDIA_SPEED)
    }
}

// ---- Clip time ----

/// True when keys on a video layer say which second of its file shows (`"clipTime"`). They move
/// the picture only: the clip's own sound keeps playing as it did.
pub fn animates_clip_time(layer: &Layer) -> bool {
    layer.layer_type == LayerType::Video
        && names_key(&layer.animations, "clipTime")
        && animates_sound_key(layer, "clipTime")
}

/// The file second a `clipTime` animation shows at layer clock `time`; `plain` is what the clip
/// would show without one, and still shows before the first key.
pub(crate) fn clip_time_at(layer: &Layer, time: f64, plain: f64) -> f64 {
    let Ok(enabled) = enabled_animations(&layer.animations) else {
        return plain;
    };
    let ordered = ordered_animations(enabled);
    let mut state = Map::new();
    state.insert("clipTime".to_string(), json!(plain));
    let layer_map = state.clone();
    apply_operations(
        &mut state,
        layer,
        &layer_map,
        &ordered,
        time,
        &EvalContext::layer_default(),
        Some(&["clipTime"]),
        true,
        &mut HashMap::new(),
        None,
        None,
    );
    let shown = state.get("clipTime").and_then(Value::as_f64);
    shown.filter(|v| v.is_finite()).unwrap_or(plain).max(0.0)
}

// ---- Stagger planning ----

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StaggerOrder {
    Timeline,
    Reverse,
    Selection,
    Center,
    Random,
}

#[derive(Debug, Clone)]
pub struct StaggerPart {
    pub layer_id: String,
    pub animation_id: String,
    pub start: f64,
    pub duration: Option<f64>,
    pub length: f64,
}

#[derive(Debug, Clone)]
pub struct StaggerItem {
    pub key: String,
    pub label: String,
    pub position: usize,
    pub parts: Vec<StaggerPart>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StaggerChange {
    pub layer_id: String,
    pub animation_id: String,
    pub start: f64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct StaggerPlanResult {
    pub changes: Vec<StaggerChange>,
    pub problem: Option<String>,
    pub longest_delay: Option<f64>,
    pub last_start: Option<f64>,
    pub places: Option<usize>,
    pub item_count: usize,
}

/// Assigns cascade slot indices to items.
pub fn stagger_slots(items: &[StaggerItem], order: StaggerOrder, seed: u32) -> Vec<(usize, usize)> {
    let mut by_timeline: Vec<usize> = (0..items.len()).collect();
    by_timeline.sort_by(|&a, &b| items[a].position.cmp(&items[b].position).then(a.cmp(&b)));
    match order {
        StaggerOrder::Selection => (0..items.len()).map(|i| (i, i)).collect(),
        StaggerOrder::Reverse => {
            by_timeline.reverse();
            by_timeline
                .into_iter()
                .enumerate()
                .map(|(slot, idx)| (idx, slot))
                .collect()
        }
        StaggerOrder::Center => {
            let middle = (by_timeline.len() as f64 - 1.0) / 2.0;
            let mut slotted: Vec<(usize, usize)> = by_timeline
                .into_iter()
                .enumerate()
                .map(|(pos, idx)| (idx, ((pos as f64 - middle).abs().floor()) as usize))
                .collect();
            slotted.sort_by_key(|&(_, slot)| slot);
            slotted
        }
        StaggerOrder::Random => {
            let mut shuffled = by_timeline;
            let mut rng = Mulberry32::new(seed);
            for i in (1..shuffled.len()).rev() {
                let other = (rng.next_f64() * (i as f64 + 1.0)).floor() as usize;
                shuffled.swap(i, other);
            }
            shuffled
                .into_iter()
                .enumerate()
                .map(|(slot, idx)| (idx, slot))
                .collect()
        }
        StaggerOrder::Timeline => by_timeline
            .into_iter()
            .enumerate()
            .map(|(slot, idx)| (idx, slot))
            .collect(),
    }
}

/// Computes millisecond-rounded stagger start patches within `scene_duration`.
pub fn stagger_plan(
    items: &[StaggerItem],
    delay: f64,
    order: StaggerOrder,
    seed: u32,
    scene_duration: f64,
) -> StaggerPlanResult {
    let refused = |problem: String, longest_delay: Option<f64>| StaggerPlanResult {
        changes: Vec::new(),
        problem: Some(problem),
        longest_delay,
        last_start: None,
        places: None,
        item_count: items.len(),
    };
    if !delay.is_finite() || delay < 0.0 || delay > MAX_TIME {
        return refused(
            format!("The stagger delay must be a number of seconds from 0 to {MAX_TIME}."),
            None,
        );
    }
    if items.len() < 2 {
        return refused(
            "Select two or more animations, or two or more layers with animations, to stagger."
                .to_string(),
            None,
        );
    }
    let tol = 1e-9;
    let round_ms = |v: f64| (v * 1000.0).round() / 1000.0;
    let floor_ms = |v: f64| (v * 1000.0 + tol).floor() / 1000.0;
    let scene_end = scene_duration.clamp(0.0, MAX_TIME);

    let slots = stagger_slots(items, order, seed);
    let mut entries: Vec<(usize, usize, f64, f64)> = Vec::with_capacity(slots.len());
    for (idx, slot) in slots {
        let item = &items[idx];
        let start = item
            .parts
            .iter()
            .map(|p| p.start)
            .fold(f64::INFINITY, f64::min);
        let end = item
            .parts
            .iter()
            .map(|p| p.start + p.length)
            .fold(f64::NEG_INFINITY, f64::max);
        entries.push((idx, slot, start, end - start));
    }
    let base = entries.iter().map(|e| e.2).fold(f64::INFINITY, f64::min);

    let mut longest_delay = Some(f64::INFINITY);
    for &(_, slot, _, length) in &entries {
        let room = scene_end - base - length;
        if room < -tol {
            longest_delay = None;
            break;
        }
        if slot > 0
            && let Some(ld) = longest_delay.as_mut()
        {
            *ld = ld.min(floor_ms(room / slot as f64));
        }
    }
    if let Some(ld) = longest_delay.as_mut() {
        *ld = ld.clamp(0.0, MAX_TIME);
    }

    for &(idx, slot, _, length) in &entries {
        let end = base + slot as f64 * delay + length;
        if end > scene_end + tol {
            let label = &items[idx].label;
            let what = format!(
                "\"{label}\" would end at {} s, after the scene ends at {} s",
                round_ms(end),
                round_ms(scene_end)
            );
            return match longest_delay {
                Some(longest) if slot != 0 => refused(
                    format!(
                        "With a {} s delay, {what}. The longest delay that fits is {} s.",
                        round_ms(delay),
                        round_ms(longest)
                    ),
                    longest_delay,
                ),
                _ => refused(
                    format!(
                        "{what}, even without a delay. Make the scene longer or the animations shorter."
                    ),
                    longest_delay,
                ),
            };
        }
    }

    let mut changes = Vec::new();
    let mut last_slot = 0usize;
    for &(idx, slot, block_start, _) in &entries {
        last_slot = last_slot.max(slot);
        let shift = round_ms(base + slot as f64 * delay) - block_start;
        for part in &items[idx].parts {
            let latest = (scene_end - part.length)
                .max(0.0)
                .min((MAX_TIME - part.duration.unwrap_or(0.0)).max(0.0));
            let next_start = round_ms(part.start + shift).clamp(0.0, latest);
            if (next_start - part.start).abs() > tol {
                changes.push(StaggerChange {
                    layer_id: part.layer_id.clone(),
                    animation_id: part.animation_id.clone(),
                    start: next_start,
                });
            }
        }
    }

    StaggerPlanResult {
        changes,
        problem: None,
        longest_delay,
        last_start: Some(round_ms(base + last_slot as f64 * delay)),
        places: Some(if delay == 0.0 { 1 } else { last_slot + 1 }),
        item_count: items.len(),
    }
}

/// Ensures `SceneFinish` import is utilized cleanly.
pub fn has_scene_finish(scene: &Scene) -> bool {
    let _: Option<&SceneFinish> = scene.finish.as_ref();
    scene.finish.is_some() || scene.letterbox.is_some()
}
