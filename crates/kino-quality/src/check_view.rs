//! Unified scene Check View with `rayon` parallel sampling, `stillKey` caching,
//! linked component expansion, text `inkBox` calculation, and query/analysis helpers.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use kino_anim::{
    AnimationTreeEntry, BACKGROUND_OWNER_ID, EffectKind, EvalContext, ExpandComponentsOptions,
    PROGRAM_EFFECT, animation_tree_entries, background_layer, definition_of, easing_at, effects_at,
    evaluate_layer, expand_components, is_animation_enabled, is_nested_scene, loops, mask_style,
    media_shown, nested_camera, resolve_playback, runs_on, scene_camera, total_unit_delay,
    unit_delay, visible_by_operations,
};
use kino_geom::camera::{CameraState, camera_blur_at};
use kino_geom::room::{seen_by, turn_in_room};
use kino_geom::tilt::{TiltState, has_tilt};
use kino_geom::{Affine2D, LayerTransform, layer_matrix, parse_hex_color};
use kino_schema::{
    Animation, AnimationFillMode, ClipLink, Cue, CueKind, Document, EasingSpec, Layer, LayerRole,
    LayerType, Paint, Rhythm, Scene, SceneAssertion, SceneRest, SourceEntry, TextAlign, TextCase,
    TextResize, TextUnit, TimedAnimation, VideoType,
};
use kino_text::{
    FontRegistry, FontSpec, TextAlign as KTextAlign, TextCase as KTextCase, TextLayoutInput,
    TextResize as KTextResize, TextUnitMode, VerticalAlign as KVerticalAlign, layout_text,
    resize_text_box, text_units,
};
use rayon::prelude::*;
use serde_json::Value;

use crate::drawn_cuts::with_drawn;
use crate::programs::ProgramReport;
use crate::types::{
    DoodleFrom, DrawnInfo, FontFacts, ItemSamples, ItemShadow, ItemSource, ItemStroke,
    QualityError, Rect, SampleRun, SubjectSamples, TextLineInfo, TweenSource, ViewBehavior,
    ViewEffect, ViewMove, ViewRetime, ViewTween, WrapWidths, role_str,
};

/// Default sampling frame rate for CheckView.
pub const DEFAULT_FPS: f64 = 30.0;
/// Above this many layer-samples (`layers * times`), auto-drop to 15 fps.
pub const MAX_EVALUATIONS: usize = 1_000_000;
/// Margin around animation edges where `stillKey` forces fresh evaluation.
const STILL_MARGIN: f64 = 0.002;
/// Planned stills count for at most this many seconds per scene.
pub const REST_MOST: f64 = 4.0;
/// Footage behind a full-frame tint this dark or darker is wallpaper.
const DIMMED: f64 = 0.35;
const FULL_FRAME: f64 = 0.9;

const PLACE_KEYS: &[&str] = &["x", "y", "scaleX", "scaleY", "rotation"];
const MOVE_KEYS: &[&str] = &["x", "y", "scaleX", "scaleY", "rotation", "width", "height"];
pub const FADE_KEYS: &[&str] = &["opacity", "fill", "stroke", "background", "color", "reveal"];
const BLUR_EFFECT_KEYS: &[&str] = &["directional-blur", "zoom-blur", "spin-blur"];
const EDGE_EFFECT_KEYS: &[&str] = &["edge-fill", "mirror", "kaleidoscope"];
const TRIM_MOTION_KEYS: &[&str] = &["strokeStart", "strokeEnd", "strokeOffset", "dashOffset"];
const PARTICLE_EFFECT_KEYS: &[&str] = &[
    "snow",
    "rain",
    "dust",
    "sparks",
    "embers",
    "confetti",
    "bokeh",
    "fog",
    "stars",
    "fireflies",
    "bubbles",
    "ash",
    "petals",
];
const SMEAR_TO_BLUR: f64 = 0.288_675_134_594_812_87; // 1 / sqrt(12)

/// Options for building a `CheckView`.
#[derive(Clone, Default)]
pub struct CheckViewOptions<'a> {
    pub fonts: Option<&'a FontRegistry>,
    pub fps: Option<f64>,
    pub reuse: bool,
}

impl<'a> CheckViewOptions<'a> {
    pub fn standard() -> Self {
        Self {
            fonts: None,
            fps: None,
            reuse: true,
        }
    }
}

/// One sampled layer item inside `CheckView`.
#[derive(Debug, Clone)]
pub struct ViewItem {
    pub id: String,
    pub name: String,
    pub kind: String,
    pub role: Option<String>,
    pub perpetual: bool,
    pub scene_camera: bool,
    /// Stands in a place the scene's camera moves through, so its boxes are where the camera
    /// shows it and moving it on the canvas is not how to place it.
    pub in_room: bool,
    pub loops: bool,
    pub allow_overlap: bool,
    pub blend_mode: String,
    pub move_id: Option<String>,
    pub overlay: bool,
    pub cutout_of: Option<String>,
    /// The clip this is without its subject (`cut_out {output:"background"}`).
    pub background_of: Option<String>,
    pub subject_box: Option<[f64; 4]>,
    pub z: usize,
    pub parent_id: Option<String>,
    pub clip_ids: Vec<String>,
    pub mask_id: Option<String>,
    pub is_mask: bool,
    pub mask_invert: bool,
    pub text: Option<String>,
    pub texts: Option<Vec<String>>,
    pub counter: bool,
    pub font_size: Option<f64>,
    pub font_weight: Option<f64>,
    pub font_family: Option<String>,
    pub text_align: Option<String>,
    pub letter_spacing: Option<f64>,
    pub text_case: Option<String>,
    pub scene_background: bool,
    pub fill: Option<Paint>,
    pub painted: bool,
    pub opaque: bool,
    pub keyed: bool,
    pub paint_alpha: Option<f64>,
    pub stroke: Option<ItemStroke>,
    pub drawn: Option<DrawnInfo>,
    pub doodle_from: Option<DoodleFrom>,
    pub shadow: Option<ItemShadow>,
    pub blur: f64,
    pub radius: f64,
    pub rest_width: f64,
    pub rest_height: f64,
    pub rest_x: f64,
    pub text_resize: Option<String>,
    pub src: Option<String>,
    pub ui_zoom: Option<f64>,
    pub font: Option<FontFacts>,
    pub line_sets: Option<Vec<Vec<TextLineInfo>>>,
    pub wrap_widths: Option<WrapWidths>,
    pub source: ItemSource,
    pub samples: ItemSamples,
}

/// Unified quality-checker view of one expanded kino scene.
#[derive(Debug, Clone)]
pub struct CheckView {
    pub width: f64,
    pub height: f64,
    pub duration: f64,
    pub fps: f64,
    pub times: Vec<f64>,
    pub scene_id: String,
    pub scene_name: String,
    pub scene: Scene,
    pub cues: Vec<Cue>,
    pub clip_links: Vec<ClipLink>,
    pub sources: Option<Vec<SourceEntry>>,
    pub audio_layers: Vec<Layer>,
    pub video_type: Option<VideoType>,
    pub rhythm: Option<Rhythm>,
    pub background: Option<Paint>,
    pub audio: bool,
    /// The layers GPU programs read as pictures: (the layer with the program, the layer it reads).
    pub program_inputs: Vec<(String, String)>,
    /// The texts among them, however many programs pass them on: (the layer with the program, the text).
    pub program_texts: Vec<(String, String)>,
    /// The words programs draw from hidden text layers (`programs.rs`).
    pub program_prints: Vec<crate::programs::ProgramPrint>,
    pub items: Vec<ViewItem>,
    pub tweens: Vec<ViewTween>,
    pub effects: Vec<ViewEffect>,
    pub behaviors: Vec<ViewBehavior>,
    pub retimes: Vec<ViewRetime>,
    pub assertions: Vec<SceneAssertion>,
    pub rests: Vec<SceneRest>,
    pub moves: Vec<ViewMove>,
    /// What the scene's programs do, measured on pictures (`programs.rs`). `None` until drawn.
    pub programs: Option<Arc<ProgramReport>>,
    by_id: HashMap<String, usize>,
    direct_items: HashMap<String, usize>,
    layers_by_id: HashMap<String, usize>,
    tweens_by_item: HashMap<String, Vec<usize>>,
}

/// Aggregated motion starting at one time on one item.
#[derive(Debug, Clone)]
pub struct MotionGroup {
    pub item_id: String,
    pub start: f64,
    pub end: f64,
    pub duration: f64,
    pub easing: String,
    pub intensity: u32,
    pub kind: String,
    pub tween_indices: Vec<usize>,
}

/// One section `{start, end}` in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct SceneSection {
    pub start: f64,
    pub end: f64,
}

/// Easing curve characteristics.
#[derive(Debug, Clone, Copy, Default)]
struct CurveInfo {
    overshoots: bool,
    linear: bool,
    wobbles: bool,
}

#[derive(Debug, Clone, Copy)]
struct ChangeWindow {
    from: f64,
    to: f64,
    start: f64,
}

/// Local evaluated state of a layer at one timestamp (before parent multiplication).
#[derive(Debug, Clone)]
struct LocalEval {
    local_matrix: Affine2D,
    local_alpha: f64,
    local_blur: f64,
    local_smear: f64,
    local_box: Rect,
    /// When per-unit text animation runs, box is already in parent space and scale is min unit scale.
    parent_space_box: Option<Rect>,
    unit_scale_mult: Option<f64>,
    luma: f32,
    colors: Vec<String>,
    text_index: i16,
    line_set: i16,
    visible: bool,
    z: f64,
    /// How it is turned in the room its scene's camera looks at.
    tilt: Option<TiltState>,
    #[allow(dead_code)]
    width: f64,
    #[allow(dead_code)]
    height: f64,
}

#[inline]
fn finite(v: f64, fallback: f64) -> f64 {
    if v.is_finite() { v } else { fallback }
}

#[inline]
fn clamp01(v: f64) -> f64 {
    finite(v, 1.0).clamp(0.0, 1.0)
}

#[inline]
pub fn sec(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

fn curve_of(easing: &EasingSpec, intensity: u32) -> CurveInfo {
    if let EasingSpec::Named(name) = easing {
        if name == "steps" {
            return CurveInfo {
                overshoots: false,
                linear: false,
                wobbles: false,
            };
        }
        if name == "linear" || name == "none" {
            return CurveInfo {
                overshoots: false,
                linear: true,
                wobbles: false,
            };
        }
    }
    // The name is read once, not at each of the 99 steps.
    let known = easing.normalize();
    let easing = known.as_ref().unwrap_or(easing);
    let mut overshoots = false;
    let mut straight = true;
    let mut wobbles = false;
    let mut highest = 0.0_f64;
    for step in 1..100 {
        let x = step as f64 / 100.0;
        let Ok(y) = easing_at(easing, x, intensity) else {
            straight = false;
            break;
        };
        if !(-0.002..=1.002).contains(&y) {
            overshoots = true;
        }
        if (y - x).abs() > 0.02 {
            straight = false;
        }
        let kept = y.clamp(0.0, 1.0);
        if kept < highest - 0.01 {
            wobbles = true;
        }
        if kept > highest {
            highest = kept;
        }
    }
    CurveInfo {
        overshoots,
        linear: straight,
        wobbles,
    }
}

pub fn easing_key(easing: &EasingSpec) -> String {
    match easing {
        EasingSpec::Named(s) => s.clone(),
        EasingSpec::CubicBezier(c) => format!(
            "[{},{},{},{}]",
            (c[0] * 100.0).round() / 100.0,
            (c[1] * 100.0).round() / 100.0,
            (c[2] * 100.0).round() / 100.0,
            (c[3] * 100.0).round() / 100.0
        ),
    }
}

fn stroke_weight(layer: &Layer) -> f64 {
    if layer.layer_type == LayerType::Text {
        return 0.0;
    }
    let pen = layer
        .extra
        .get("penSize")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    finite(layer.stroke_width, 0.0).max(finite(pen, 0.0))
}

/// Parses hex color string into `[r, g, b, a]` (0..=255).
pub fn hex_rgba(color: &str) -> Option<[u8; 4]> {
    parse_hex_color(color).map(|c| [c.r, c.g, c.b, c.a])
}

/// Relative luminance (WCAG) of `[r, g, b]` in 0..=255.
#[inline]
pub fn luminance(rgb: [u8; 3]) -> f64 {
    let ch = |v: u8| {
        let c = v as f64 / 255.0;
        if c <= 0.03928 {
            c / 12.92
        } else {
            ((c + 0.055) / 1.055).powf(2.4)
        }
    };
    0.2126 * ch(rgb[0]) + 0.7152 * ch(rgb[1]) + 0.0722 * ch(rgb[2])
}

/// WCAG contrast ratio between two relative luminances.
#[inline]
pub fn contrast_of(lum_a: f64, lum_b: f64) -> f64 {
    let (light, dark) = if lum_a > lum_b {
        (lum_a, lum_b)
    } else {
        (lum_b, lum_a)
    };
    (light + 0.05) / (dark + 0.05)
}

/// Whether a paint is a multi-stop gradient.
pub fn is_gradient(paint: &Paint) -> bool {
    matches!(paint, Paint::Gradient(g) if g.stops.len() >= 2)
}

/// Extracts all valid hex colors from a paint.
pub fn paint_colors(paint: Option<&Paint>) -> Vec<String> {
    match paint {
        Some(Paint::Solid(s)) => {
            if hex_rgba(s).is_some() {
                vec![s.clone()]
            } else {
                Vec::new()
            }
        }
        Some(Paint::Gradient(g)) => g
            .stops
            .iter()
            .filter(|st| hex_rgba(&st.color).is_some())
            .map(|st| st.color.clone())
            .collect(),
        None => Vec::new(),
    }
}

fn fill_alpha(paint: &Paint, least: bool) -> f64 {
    match paint {
        Paint::Solid(s) => hex_rgba(s).map_or(0.0, |c| c[3] as f64 / 255.0),
        Paint::Gradient(g) => {
            let iter = g
                .stops
                .iter()
                .map(|st| hex_rgba(&st.color).map_or(0.0, |c| c[3] as f64 / 255.0));
            if least {
                iter.fold(f64::INFINITY, f64::min).min(1.0)
            } else {
                iter.fold(0.0_f64, f64::max)
            }
        }
    }
}

fn animation_keys(anim: &Animation) -> Vec<String> {
    let mut keys: Vec<String> = Vec::new();
    let mut push_unique = |k: String| {
        if !keys.contains(&k) {
            keys.push(k);
        }
    };
    match anim {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            for k in t.from.keys() {
                push_unique(k.clone());
            }
            for k in t.to.keys() {
                push_unique(k.clone());
            }
            if t.motion_path.is_some() {
                push_unique("x".to_string());
                push_unique("y".to_string());
            }
        }
        Animation::Effect(e) => {
            if let Some(from) = &e.from {
                for k in from.keys() {
                    push_unique(format!("effect.{}.{}", e.effect, k));
                }
            }
            for k in e.to.keys() {
                push_unique(format!("effect.{}.{}", e.effect, k));
            }
        }
        Animation::Hide(_) | Animation::Show(_) => {
            push_unique("visible".to_string());
        }
        Animation::ChangeText(_) | Animation::Counter(_) | Animation::Composed(_) => {}
    }
    keys
}

fn steady_effect(anim: &Animation) -> bool {
    let Animation::Effect(e) = anim else {
        return false;
    };
    if e.behavior.is_some() {
        return false;
    }
    let Ok(def) = definition_of(e) else {
        return false;
    };
    if def.kind != EffectKind::Ranged {
        return false;
    }
    let Some(from) = &e.from else {
        // Settings that hold still say nothing about a program: its pictures do (`programs.rs`).
        return e.effect == PROGRAM_EFFECT;
    };
    from.iter().all(|(k, v)| e.to.get(k) == Some(v))
}

fn drawn_of(layer: &Layer) -> Option<DrawnInfo> {
    let modifier_type = matches!(
        layer.layer_type,
        LayerType::Rectangle | LayerType::Ellipse | LayerType::Star | LayerType::Path
    );
    if !modifier_type {
        return None;
    }
    let pen_size = finite(
        layer
            .extra
            .get("penSize")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        0.0,
    );
    let roughen_size = finite(
        layer
            .extra
            .get("roughenSize")
            .and_then(Value::as_f64)
            .unwrap_or(0.0),
        0.0,
    );
    if pen_size <= 0.0 && roughen_size <= 0.0 {
        return None;
    }
    Some(DrawnInfo {
        pen_size,
        pen_boil: finite(
            layer
                .extra
                .get("penBoil")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            0.0,
        ),
        roughen_size,
        roughen_boil: finite(
            layer
                .extra
                .get("roughenBoil")
                .and_then(Value::as_f64)
                .unwrap_or(0.0),
            0.0,
        ),
        line_art: layer
            .extra
            .get("lineArt")
            .and_then(Value::as_bool)
            .unwrap_or(false),
    })
}

fn doodle_from_of(layer: &Layer) -> Option<DoodleFrom> {
    let obj = layer.extra.get("doodleFrom")?.as_object()?;
    let target = obj.get("layer")?.as_str()?.to_string();
    let arr = obj.get("box")?.as_array()?;
    if arr.len() != 4 {
        return None;
    }
    let box_rect = [
        arr[0].as_f64()?,
        arr[1].as_f64()?,
        arr[2].as_f64()?,
        arr[3].as_f64()?,
    ];
    Some(DoodleFrom {
        layer: target,
        box_rect,
        kind: obj.get("kind").and_then(Value::as_str).map(String::from),
        pad: obj.get("pad").and_then(Value::as_f64),
        seed: obj.get("seed").and_then(Value::as_u64).map(|v| v as u32),
    })
}

fn to_text_layout_input(layer: &Layer) -> TextLayoutInput {
    TextLayoutInput {
        text: layer.text.clone(),
        font: FontSpec {
            family: if layer.font_family.is_empty() {
                "Inter".to_string()
            } else {
                layer.font_family.clone()
            },
            weight: finite(layer.font_weight, 400.0),
            style: match layer.font_style {
                kino_schema::FontStyle::Normal => kino_text::FontStyle::Normal,
                kino_schema::FontStyle::Italic => kino_text::FontStyle::Italic,
            },
            source: if layer.font_source.is_empty() {
                None
            } else {
                Some(layer.font_source.clone())
            },
            axes: layer.axes.clone().unwrap_or_default(),
            animated_axes: false,
        },
        font_size: finite(layer.font_size, 48.0).max(1.0),
        width: finite(layer.width, 0.0),
        height: finite(layer.height, 0.0),
        letter_spacing: finite(layer.letter_spacing, 0.0),
        line_height: Some(finite(layer.line_height, 1.2)),
        text_align: match layer.text_align {
            TextAlign::Left => KTextAlign::Left,
            TextAlign::Center => KTextAlign::Center,
            TextAlign::Right => KTextAlign::Right,
        },
        vertical_align: match layer.vertical_align {
            kino_schema::VerticalAlign::Top => KVerticalAlign::Top,
            kino_schema::VerticalAlign::Middle => KVerticalAlign::Middle,
            kino_schema::VerticalAlign::Bottom => KVerticalAlign::Bottom,
        },
        text_resize: match layer.text_resize {
            TextResize::Fixed => KTextResize::Fixed,
            TextResize::Height => KTextResize::Height,
            TextResize::WidthHeight => KTextResize::WidthHeight,
        },
        text_case: match layer.text_case {
            TextCase::Normal => KTextCase::None,
            TextCase::Upper => KTextCase::Upper,
            TextCase::Lower => KTextCase::Lower,
        },
        kerning: layer.kerning,
        ligatures: layer.ligatures,
        tabular_numbers: layer.tabular_numbers.unwrap_or(false),
        fill: match &layer.fill {
            Paint::Solid(s) => Some(s.clone()),
            Paint::Gradient(_) => None,
        },
        text_style_ranges: Vec::new(),
        jitter: None,
    }
}

/// Computes text ink bounding box in layer-local coordinates using `kino_text::layout_text`
/// when a `FontRegistry` is provided, or fast typographic metric estimation otherwise.
pub fn ink_box(layer: &Layer, fonts: Option<&FontRegistry>) -> Option<Rect> {
    if layer.text.trim().is_empty() {
        return None;
    }
    if let Some(reg) = fonts {
        let input = to_text_layout_input(layer);
        if let Ok(shaped) = layout_text(&input, reg) {
            if shaped.lines.is_empty() {
                return None;
            }
            let mut x0 = f64::INFINITY;
            let mut y0 = f64::INFINITY;
            let mut x1 = f64::NEG_INFINITY;
            let mut y1 = f64::NEG_INFINITY;
            for line in &shaped.lines {
                if line.width <= 0.0 {
                    continue;
                }
                let mut drawn = false;
                for glyph in &line.glyphs {
                    let b = glyph.bounds;
                    if glyph.hidden || (b.width == 0.0 && b.height == 0.0) {
                        continue;
                    }
                    let left = line.x + glyph.x + b.x;
                    let top = line.y + glyph.y + b.y;
                    x0 = x0.min(left);
                    y0 = y0.min(top);
                    x1 = x1.max(left + b.width);
                    y1 = y1.max(top + b.height);
                    drawn = true;
                }
                if !drawn {
                    let asc = if line.ascent > 0.0 {
                        line.ascent
                    } else {
                        layer.font_size * 0.8
                    };
                    let desc = if line.descent > 0.0 {
                        line.descent
                    } else {
                        layer.font_size * 0.2
                    };
                    x0 = x0.min(line.x);
                    y0 = y0.min(line.y - asc);
                    x1 = x1.max(line.x + line.width);
                    y1 = y1.max(line.y + desc);
                }
            }
            if x0.is_finite() {
                return Some(Rect::new(x0, y0, x1, y1));
            }
        }
    }

    // Metric fallback when no font registry is loaded.
    let lines = estimate_text_lines(layer);
    if lines.is_empty() {
        return None;
    }
    let fs = finite(layer.font_size, 48.0).max(1.0);
    let lh = fs * finite(layer.line_height, 1.2);
    let box_w = finite(layer.width, 0.0);
    let max_line_w = lines.iter().map(|l| l.width).fold(0.0_f64, f64::max);
    let used_w = if layer.text_resize == TextResize::WidthHeight || box_w <= 0.0 {
        max_line_w
    } else {
        box_w
    };
    let mut x0 = f64::INFINITY;
    let mut x1 = f64::NEG_INFINITY;
    for line in &lines {
        let lx = match layer.text_align {
            TextAlign::Left => 0.0,
            TextAlign::Center => ((used_w - line.width) * 0.5).max(0.0),
            TextAlign::Right => (used_w - line.width).max(0.0),
        };
        x0 = x0.min(lx);
        x1 = x1.max(lx + line.width);
    }
    let total_h = (lines.len() as f64 - 1.0) * lh + fs;
    let y0 = 0.0;
    let y1 = total_h.max(fs);
    Some(Rect::new(x0, y0, x1, y1))
}

fn resize_text_layer(layer: &mut Layer, fonts: Option<&FontRegistry>) {
    if layer.layer_type != LayerType::Text || layer.text_resize == TextResize::Fixed {
        return;
    }
    if let Some(reg) = fonts {
        let input = to_text_layout_input(layer);
        if let Ok(shaped) = layout_text(&input, reg) {
            let resized = resize_text_box(layer.x, layer.y, &input, &shaped);
            layer.x = resized.x;
            layer.y = resized.y;
            layer.width = resized.width;
            layer.height = resized.height;
        }
    }
}

fn shaped_text_lines(layer: &Layer, fonts: Option<&FontRegistry>) -> Vec<TextLineInfo> {
    if let Some(reg) = fonts {
        let input = to_text_layout_input(layer);
        if let Ok(shaped) = layout_text(&input, reg) {
            let utf16: Vec<u16> = shaped.text.encode_utf16().collect();
            let mut out = Vec::with_capacity(shaped.lines.len());
            for (idx, line) in shaped.lines.iter().enumerate() {
                let soft = if idx + 1 < shaped.lines.len() {
                    let next_start = shaped.lines[idx + 1].utf16_start;
                    let between =
                        &utf16[line.utf16_end.min(utf16.len())..next_start.min(utf16.len())];
                    !between.contains(&(b'\n' as u16))
                } else {
                    false
                };
                out.push(TextLineInfo {
                    text: line.text.trim().to_string(),
                    width: line.width,
                    soft,
                });
            }
            return out;
        }
    }
    estimate_text_lines(layer)
}

#[derive(Debug, Clone)]
struct CounterFmt {
    prefix: String,
    suffix: String,
    decimals: usize,
    commas: bool,
    min_int_digits: usize,
    plus_sign: bool,
}

fn parse_counter_fmt(text: &str, from: f64, to: f64, step: f64) -> CounterFmt {
    let bytes = text.as_bytes();
    let mut start = None;
    let mut end = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i].is_ascii_digit() {
            let mut s = i;
            if s > 0 && matches!(bytes[s - 1], b'+' | b'-') {
                s -= 1;
            }
            let mut e = i + 1;
            while e < bytes.len()
                && (bytes[e].is_ascii_digit() || bytes[e] == b',' || bytes[e] == b'.')
            {
                e += 1;
            }
            while e > i && matches!(bytes[e - 1], b',' | b'.') {
                e -= 1;
            }
            start = Some(s);
            end = e;
            break;
        }
        i += 1;
    }
    let dec_places = |v: f64| -> usize {
        if !v.is_finite() {
            return 0;
        }
        let s = format!("{:.6}", v);
        let trimmed = s.trim_end_matches('0');
        match trimmed.find('.') {
            Some(dot) => trimmed.len().saturating_sub(dot + 1),
            None => 0,
        }
    };
    let mut decimals = dec_places(from).max(dec_places(to)).max(dec_places(step));
    if let Some(s) = start {
        let num = &text[s..end];
        let plus_sign = num.starts_with('+');
        let unsigned = num.trim_start_matches(['+', '-']);
        let commas = unsigned.contains(',');
        let (int_part, frac_part) = match unsigned.split_once('.') {
            Some((a, b)) => (a, b),
            None => (unsigned, ""),
        };
        decimals = decimals.max(frac_part.len()).min(6);
        let clean_int: String = int_part.chars().filter(|c| c.is_ascii_digit()).collect();
        let min_int_digits = if clean_int.starts_with('0') && clean_int.len() > 1 {
            clean_int.len()
        } else {
            1
        };
        CounterFmt {
            prefix: text[..s].to_string(),
            suffix: text[end..].to_string(),
            decimals,
            commas,
            min_int_digits,
            plus_sign,
        }
    } else {
        CounterFmt {
            prefix: String::new(),
            suffix: String::new(),
            decimals: decimals.min(6),
            commas: false,
            min_int_digits: 1,
            plus_sign: false,
        }
    }
}

fn format_counter_value(fmt: &CounterFmt, val: f64) -> String {
    let neg = val < -1e-9;
    let abs_v = val.abs();
    let formatted = format!("{:.*}", fmt.decimals, abs_v);
    let (int_raw, frac_part) = match formatted.split_once('.') {
        Some((a, b)) => (a, Some(b)),
        None => (formatted.as_str(), None),
    };
    let padded = if int_raw.len() < fmt.min_int_digits {
        format!(
            "{}{int_raw}",
            "0".repeat(fmt.min_int_digits - int_raw.len())
        )
    } else {
        int_raw.to_string()
    };
    let with_commas = if fmt.commas && padded.len() > 3 {
        let mut s = String::with_capacity(padded.len() + padded.len() / 3);
        let rem = padded.len() % 3;
        for (idx, ch) in padded.chars().enumerate() {
            if idx > 0 && (idx == rem || (idx > rem && (idx - rem) % 3 == 0)) {
                s.push(',');
            }
            s.push(ch);
        }
        s
    } else {
        padded
    };
    let sign = if neg {
        "-"
    } else if fmt.plus_sign && abs_v > 1e-9 {
        "+"
    } else {
        ""
    };
    match frac_part {
        Some(f) => format!("{}{sign}{with_commas}.{f}{}", fmt.prefix, fmt.suffix),
        None => format!("{}{sign}{with_commas}{}", fmt.prefix, fmt.suffix),
    }
}

/// How long a Change text's effect plays on `text`: its duration
/// plus the delay before its last unit, counting text units laid out with the check's fonts,
/// only for an effect with a stagger.
fn text_effect_total_len(
    layer: &Layer,
    effect: Option<&kino_schema::TextEffect>,
    text: &str,
    fonts: Option<&FontRegistry>,
) -> f64 {
    let Some(ef) = effect else {
        return 0.0;
    };
    let dur = finite(ef.duration, 0.0).max(0.0);
    let mode = match ef.unit {
        TextUnit::Letters => TextUnitMode::Letters,
        TextUnit::Words => TextUnitMode::Words,
        TextUnit::Lines => TextUnitMode::Lines,
        TextUnit::Layer => TextUnitMode::Layer,
    };
    let count = if finite(ef.stagger, 0.0) > 0.0 && mode != TextUnitMode::Layer {
        kino_text::text_unit_count(&to_text_layout_input(layer), text, mode, fonts)
    } else {
        1
    };
    // Total unit delay: none under a range, the effect's own delays, else the stagger.
    if ef
        .range
        .as_ref()
        .is_some_and(|range| !matches!(range, Value::Null | Value::Bool(false)))
    {
        return dur;
    }
    if let Some(delays) = ef.extra.get("delays").and_then(Value::as_array)
        && !delays.is_empty()
    {
        let most = delays
            .iter()
            .take(count.max(1))
            .map(|delay| delay.as_f64().filter(|v| v.is_finite()).unwrap_or(0.0))
            .fold(0.0_f64, f64::max);
        return dur + most;
    }
    let order = match ef.order {
        kino_schema::TextUnitOrder::Forward => kino_text::TextUnitOrder::Forward,
        kino_schema::TextUnitOrder::Reverse => kino_text::TextUnitOrder::Reverse,
        kino_schema::TextUnitOrder::CenterOut => kino_text::TextUnitOrder::CenterOut,
        kino_schema::TextUnitOrder::EdgesIn => kino_text::TextUnitOrder::EdgesIn,
        kino_schema::TextUnitOrder::Random => kino_text::TextUnitOrder::Random,
    };
    dur + kino_text::total_unit_delay(ef.stagger, order, false, count)
}

/// Whether a text layer changes its words over time (a Change text or a Counter that is on).
pub fn has_text_changes(layer: &Layer) -> bool {
    layer.layer_type == LayerType::Text
        && layer.animations.iter().any(|a| {
            is_animation_enabled(a) && matches!(a, Animation::ChangeText(_) | Animation::Counter(_))
        })
}

/// The words a text layer shows at scene `time`, after its Change texts and Counters.
/// `fonts` counts the units that stagger an effect.
pub fn shown_text_at(layer: &Layer, time: f64, fonts: Option<&FontRegistry>) -> String {
    if !has_text_changes(layer) {
        return layer.text.clone();
    }
    let clock = resolve_playback(layer, time).time;
    let mut ops: Vec<(f64, usize, &Animation)> = layer
        .animations
        .iter()
        .enumerate()
        .filter(|(_, a)| {
            is_animation_enabled(a) && matches!(a, Animation::ChangeText(_) | Animation::Counter(_))
        })
        .map(|(i, a)| (finite(a.start(), 0.0), i, a))
        .collect();
    ops.sort_by(|a, b| a.0.total_cmp(&b.0).then_with(|| a.1.cmp(&b.1)));

    let mut cur_text = layer.text.clone();
    for (op_start, _, anim) in ops {
        if clock + 1e-6 < op_start {
            break;
        }
        match anim {
            Animation::ChangeText(ct) => {
                let out_len = text_effect_total_len(layer, ct.out.as_ref(), &cur_text, fonts);
                let appear = if ct.overlap {
                    op_start
                } else {
                    op_start + out_len
                };
                if clock + 1e-6 >= appear {
                    cur_text = ct.text.clone();
                }
            }
            Animation::Counter(c) => {
                let dur = finite(c.duration, 1.0).max(1e-6);
                let progress = ((clock - op_start) / dur).clamp(0.0, 1.0);
                let eased = easing_at(&c.easing, progress, c.intensity.unwrap_or(50))
                    .unwrap_or(progress)
                    .clamp(0.0, 1.0);
                let step = finite(c.step, 1.0).max(1e-6);
                let ratio = (c.to - c.from).abs() / step;
                let count = if ratio == 0.0 {
                    0u64
                } else {
                    (ratio - 1e-9).ceil().max(1.0) as u64
                };
                let idx = if progress >= 1.0 {
                    count
                } else {
                    ((eased * ratio + 1e-9).floor().max(0.0) as u64).min(count)
                };
                let val = if idx >= count {
                    c.to
                } else if idx == 0 {
                    c.from
                } else {
                    let dir = if c.to >= c.from { 1.0 } else { -1.0 };
                    c.from + dir * (idx as f64) * step
                };
                let fmt = parse_counter_fmt(&layer.text, c.from, c.to, step);
                cur_text = format_counter_value(&fmt, val);
            }
            _ => {}
        }
    }
    cur_text
}

fn per_unit_mode_of(layer: &Layer) -> Option<TextUnitMode> {
    if layer.layer_type != LayerType::Text || has_text_changes(layer) {
        return None;
    }
    let mut best: Option<TextUnitMode> = None;
    let rank = |m: TextUnitMode| -> u8 {
        match m {
            TextUnitMode::Letters => 0,
            TextUnitMode::Words => 1,
            TextUnitMode::Lines => 2,
            TextUnitMode::Layer => 3,
        }
    };
    for anim in &layer.animations {
        if !is_animation_enabled(anim) {
            continue;
        }
        if let Animation::In(t) | Animation::Out(t) | Animation::Custom(t) = anim {
            let mode = match t.unit.unwrap_or(TextUnit::Layer) {
                TextUnit::Letters => TextUnitMode::Letters,
                TextUnit::Words => TextUnitMode::Words,
                TextUnit::Lines => TextUnitMode::Lines,
                TextUnit::Layer => TextUnitMode::Layer,
            };
            if mode != TextUnitMode::Layer && best.is_none_or(|b| rank(mode) < rank(b)) {
                best = Some(mode);
            }
        }
    }
    best
}

const MAX_UNITS: usize = 6;

fn sampled_unit_indices(count: usize) -> Vec<usize> {
    if count <= MAX_UNITS {
        return (0..count).collect();
    }
    let mut picks = vec![0usize, count - 1];
    for step in 1..(MAX_UNITS - 1) {
        let idx = ((step * (count - 1)) as f64 / (MAX_UNITS - 1) as f64).round() as usize;
        if !picks.contains(&idx) {
            picks.push(idx);
        }
    }
    picks.sort_unstable();
    picks
}

fn estimate_text_lines(layer: &Layer) -> Vec<TextLineInfo> {
    let fs = finite(layer.font_size, 48.0).max(1.0);
    let tracking = finite(layer.letter_spacing, 0.0) * fs / 100.0;
    let char_w = fs * 0.56 + tracking;
    let max_w = if layer.text_resize == TextResize::WidthHeight || layer.width <= 0.0 {
        f64::INFINITY
    } else {
        layer.width
    };
    let mut out = Vec::new();
    for raw_line in layer.text.split('\n') {
        let words: Vec<&str> = raw_line.split_whitespace().collect();
        if words.is_empty() {
            continue;
        }
        let mut current = String::new();
        for word in words {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current} {word}")
            };
            let w = candidate.chars().count() as f64 * char_w;
            if !current.is_empty() && w > max_w + 0.5 {
                let cw = current.chars().count() as f64 * char_w;
                out.push(TextLineInfo {
                    text: current,
                    width: cw,
                    soft: true,
                });
                current = word.to_string();
            } else {
                current = candidate;
            }
        }
        if !current.is_empty() {
            let cw = current.chars().count() as f64 * char_w;
            out.push(TextLineInfo {
                text: current,
                width: cw,
                soft: false,
            });
        }
    }
    out
}

fn font_facts_for(layer: &Layer, fonts: Option<&FontRegistry>) -> Option<FontFacts> {
    if layer.layer_type != LayerType::Text {
        return None;
    }
    let family = if layer.font_family.is_empty() {
        "Inter".to_string()
    } else {
        layer.font_family.clone()
    };
    let weight = finite(layer.font_weight, 400.0);
    let style = match layer.font_style {
        kino_schema::FontStyle::Normal => "normal",
        kino_schema::FontStyle::Italic => "italic",
    }
    .to_string();

    if let Some(reg) = fonts {
        let spec = FontSpec {
            family: family.clone(),
            weight,
            style: match layer.font_style {
                kino_schema::FontStyle::Normal => kino_text::FontStyle::Normal,
                kino_schema::FontStyle::Italic => kino_text::FontStyle::Italic,
            },
            source: if layer.font_source.is_empty() {
                None
            } else {
                Some(layer.font_source.clone())
            },
            axes: layer.axes.clone().unwrap_or_default(),
            animated_axes: false,
        };
        if let Ok(resolved) = reg.rendering_face(&spec) {
            let drawn_family = resolved.face.entry.family.clone();
            let drawn_weight = resolved.face.entry.weight;
            let drawn_style = match resolved.face.entry.style {
                kino_text::FontStyle::Normal => "normal",
                kino_text::FontStyle::Italic => "italic",
            }
            .to_string();
            let same_family = drawn_family.eq_ignore_ascii_case(&family);
            let mut missing_axes = Vec::new();
            if let Some(axes) = &layer.axes {
                for tag in axes.keys() {
                    if !resolved.face.entry.variable_axes.contains_key(tag) {
                        missing_axes.push(tag.clone());
                    }
                }
            }
            return Some(FontFacts {
                family,
                weight,
                style,
                drawn_family,
                drawn_weight,
                drawn_style,
                same_family,
                missing_axes,
            });
        }
    }

    Some(FontFacts {
        family: family.clone(),
        weight,
        style: style.clone(),
        drawn_family: family,
        drawn_weight: weight,
        drawn_style: style,
        same_family: true,
        missing_axes: Vec::new(),
    })
}

fn world_corners(matrix: &Affine2D, rect: Rect) -> [[f64; 2]; 4] {
    [
        (rect.x0, rect.y0),
        (rect.x1, rect.y0),
        (rect.x1, rect.y1),
        (rect.x0, rect.y1),
    ]
    .map(|(x, y)| {
        let p = matrix.transform_point(x, y);
        [p.x, p.y]
    })
}

fn box_of(points: &[[f64; 2]]) -> Rect {
    let start = Rect::new(
        f64::INFINITY,
        f64::INFINITY,
        f64::NEG_INFINITY,
        f64::NEG_INFINITY,
    );
    points.iter().fold(start, |b, [x, y]| {
        Rect::new(b.x0.min(*x), b.y0.min(*y), b.x1.max(*x), b.y1.max(*y))
    })
}

fn world_box(matrix: &Affine2D, rect: Rect) -> Rect {
    box_of(&world_corners(matrix, rect))
}

/// Where the scene's camera shows a layer's corners: the box, how large it is drawn beside its
/// own size, the slant of its top edge and the blur of its lens. None when it is behind the eye.
fn through_camera(
    camera: &CameraState,
    (width, height): (f64, f64),
    corners: [[f64; 2]; 4],
    middle: [f64; 2],
    z: f64,
    tilt: Option<&TiltState>,
) -> Option<(Rect, f64, f64, f64)> {
    let turned = tilt.map(turn_in_room);
    let placed = corners.map(|[x, y]| {
        let flat = [x - middle[0], y - middle[1], 0.0, 1.0];
        let [dx, dy, dz, _] = turned
            .as_ref()
            .map_or(flat, |turn| turn.transform_vec4(flat));
        [middle[0] + dx, middle[1] + dy, z + dz]
    });
    let seen = seen_by(camera, width, height, &placed)?;
    let rect = box_of(&seen.outline);
    // Far off the frame is far enough: a floor under the eye has no end.
    let keep = |v: f64, size: f64| v.clamp(-4.0 * size, 5.0 * size);
    let rect = Rect::new(
        keep(rect.x0, width),
        keep(rect.y0, height),
        keep(rect.x1, width),
        keep(rect.y1, height),
    );
    let slant = match seen.outline.as_slice() {
        [a, b, ..] => (b[1] - a[1]).atan2(b[0] - a[0]),
        _ => 0.0,
    };
    let blur = camera_blur_at(camera, [width, height], [middle[0], middle[1], z]);
    Some((rect, seen.scale, slant, blur))
}

fn local_matrix_of(layer: &Layer) -> Affine2D {
    layer_matrix(&LayerTransform {
        x: finite(layer.x, 0.0),
        y: finite(layer.y, 0.0),
        width: finite(layer.width, 0.0),
        height: finite(layer.height, 0.0),
        rotation: finite(layer.rotation, 0.0),
        scale_x: finite(layer.scale_x, 1.0),
        scale_y: finite(layer.scale_y, 1.0),
        skew_x: finite(layer.skew_x, 0.0),
        skew_y: finite(layer.skew_y.unwrap_or(0.0), 0.0),
        anchor: layer.anchor,
    })
}

fn change_windows(layer: &Layer, flat: &[AnimationTreeEntry]) -> Option<Vec<ChangeWindow>> {
    if flat.iter().any(|entry| loops(&entry.animation)) {
        return None;
    }
    let mut max_chars = if layer.layer_type == LayerType::Text {
        layer.text.chars().count() + 1
    } else {
        0
    };
    for anim in &layer.animations {
        if let Animation::ChangeText(ct) = anim {
            max_chars = max_chars.max(ct.text.chars().count() + 1);
        }
    }
    let effect_waits = |eff: Option<&kino_schema::TextEffect>| -> f64 {
        match eff {
            Some(e) => {
                finite(e.duration, 0.0).max(0.0)
                    + finite(e.stagger, 0.0).max(0.0) * max_chars as f64
            }
            None => 0.0,
        }
    };

    let mut windows = Vec::new();
    for anim in &layer.animations {
        if !is_animation_enabled(anim) {
            continue;
        }
        let start = anim.start();
        let (length, waits) = match anim {
            Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                let spread = if let Some(delays) = &t.delays {
                    delays
                        .iter()
                        .copied()
                        .fold(0.0_f64, |acc, d| acc.max(finite(d, 0.0)))
                } else {
                    finite(t.stagger.unwrap_or(0.0), 0.0).max(0.0) * max_chars as f64
                };
                let settle = t
                    .behavior
                    .as_ref()
                    .and_then(|b| b.overshoot.as_ref())
                    .and_then(|o| o.settle)
                    .map_or(0.0, |s| finite(s, 0.0).max(0.0));
                (t.duration, spread + settle)
            }
            Animation::Effect(e) => (e.duration, 0.0),
            Animation::Hide(_) | Animation::Show(_) => (0.0, 0.0),
            Animation::ChangeText(ct) => (
                0.0,
                effect_waits(ct.out.as_ref()) + effect_waits(ct.in_effect.as_ref()),
            ),
            Animation::Counter(c) => (
                c.duration,
                effect_waits(c.out.as_ref()) + effect_waits(c.in_effect.as_ref()),
            ),
            Animation::Composed(_) => return None,
        };
        if !start.is_finite() || !length.is_finite() {
            return None;
        }
        windows.push(ChangeWindow {
            from: start - STILL_MARGIN,
            to: start + length.max(0.0) + waits + STILL_MARGIN,
            start,
        });
    }
    Some(windows)
}

fn still_key(
    layer: &Layer,
    windows: Option<&[ChangeWindow]>,
    time: f64,
    scene_end: f64,
) -> Option<u64> {
    let windows = windows?;
    let clock = resolve_playback(layer, time);
    let media_vis = media_shown(layer, clock.time, Some(scene_end));
    let mut key: u64 = ((clock.visible as u64) << 1) | (media_vis as u64);
    for (idx, w) in windows.iter().enumerate() {
        if clock.time >= w.from && clock.time <= w.to {
            return None;
        }
        if idx < 60 && clock.time > w.start {
            key |= 1u64 << (idx + 2);
        }
    }
    Some(key)
}

/// Fast path check: true when `layer` only uses simple timed `In`/`Out`/`Custom`/`Show`/`Hide`
/// animations on basic numeric/color properties without behaviors, motion paths, keyframes,
/// per-unit text staggers, expressions, or pins.
fn can_fast_eval(layer: &Layer) -> bool {
    if layer.pin.is_some()
        || layer.text_loop.is_some()
        || !layer.playback_windows.is_empty()
        || !layer.time_bends.is_empty()
        || layer.layer_type == LayerType::Component
    {
        return false;
    }
    for anim in &layer.animations {
        if !is_animation_enabled(anim) {
            continue;
        }
        match anim {
            Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                if t.behavior.is_some()
                    || t.motion_path.is_some()
                    || t.keys.is_some()
                    || t.discrete.is_some()
                    || t.from_current == Some(true)
                    || t.anchor.is_some()
                    || t.stagger.unwrap_or(0.0) > 0.0
                    || t.delays.as_ref().is_some_and(|d| !d.is_empty())
                    || t.unit.is_some_and(|u| u != TextUnit::Layer)
                {
                    return false;
                }
                for k in t.from.keys().chain(t.to.keys()) {
                    if !matches!(
                        k.as_str(),
                        "x" | "y"
                            | "width"
                            | "height"
                            | "scaleX"
                            | "scaleY"
                            | "rotation"
                            | "opacity"
                            | "blur"
                            | "letterSpacing"
                            | "fontSize"
                    ) {
                        return false;
                    }
                }
            }
            Animation::Hide(_) | Animation::Show(_) => {}
            _ => return false,
        }
    }
    true
}

fn eval_simple_layer(layer: &Layer, time: f64, scene_end: f64) -> Layer {
    let mut out = layer.clone();
    let clock = resolve_playback(layer, time);
    let media_vis = media_shown(layer, clock.time, Some(scene_end));
    out.visible = layer.visible
        && clock.visible
        && media_vis
        && visible_by_operations(&layer.animations, clock.time);

    let mut timed: Vec<(bool, &TimedAnimation)> = layer
        .animations
        .iter()
        .filter(|a| is_animation_enabled(a))
        .filter_map(|a| match a {
            Animation::In(t) => Some((true, t)),
            Animation::Out(t) | Animation::Custom(t) => Some((false, t)),
            _ => None,
        })
        .collect();
    timed.sort_by(|a, b| a.1.start.total_cmp(&b.1.start));

    let apply_num = |out: &mut Layer, key: &str, val: f64| match key {
        "x" => out.x = val,
        "y" => out.y = val,
        "width" => out.width = val.max(0.0),
        "height" => out.height = val.max(0.0),
        "scaleX" => out.scale_x = val,
        "scaleY" => out.scale_y = val,
        "rotation" => out.rotation = val,
        "opacity" => out.opacity = val.clamp(0.0, 1.0),
        "blur" => out.blur = val.max(0.0),
        "letterSpacing" => out.letter_spacing = val,
        "fontSize" => out.font_size = val.max(1.0),
        _ => {}
    };
    let read_num = |out: &Layer, key: &str| -> f64 {
        match key {
            "x" => out.x,
            "y" => out.y,
            "width" => out.width,
            "height" => out.height,
            "scaleX" => out.scale_x,
            "scaleY" => out.scale_y,
            "rotation" => out.rotation,
            "opacity" => out.opacity,
            "blur" => out.blur,
            "letterSpacing" => out.letter_spacing,
            "fontSize" => out.font_size,
            _ => 0.0,
        }
    };

    for (is_in, t) in timed {
        let start = t.start;
        let dur = t.duration.max(0.0);
        let end = start + dur;
        let holds_before = is_in && t.fill != Some(AnimationFillMode::Forwards)
            || t.fill == Some(AnimationFillMode::Both);
        if clock.time < start {
            if holds_before {
                for (k, v) in &t.from {
                    if let Some(n) = v.as_f64() {
                        apply_num(&mut out, k, n);
                    }
                }
            }
            continue;
        }
        let progress = if dur <= 0.0 || clock.time >= end {
            1.0
        } else {
            let p = ((clock.time - start) / dur).clamp(0.0, 1.0);
            easing_at(&t.easing, p, t.intensity.unwrap_or(50)).unwrap_or(p)
        };
        let mut keys: HashSet<&str> = HashSet::new();
        for k in t.from.keys() {
            keys.insert(k.as_str());
        }
        for k in t.to.keys() {
            keys.insert(k.as_str());
        }
        for k in keys {
            let cur = read_num(&out, k);
            let from_v = t.from.get(k).and_then(Value::as_f64).unwrap_or(cur);
            let to_v = t.to.get(k).and_then(Value::as_f64).unwrap_or(cur);
            let val = from_v + (to_v - from_v) * progress;
            apply_num(&mut out, k, val);
        }
    }
    out
}

#[allow(clippy::too_many_arguments)]
fn eval_local_state(
    layer: &Layer,
    time: f64,
    scene_end: f64,
    fonts: Option<&FontRegistry>,
    fast: bool,
    has_smear: bool,
    unit_info: Option<(TextUnitMode, usize, &[usize])>,
    texts: &mut Option<Vec<String>>,
    line_sets: &mut Vec<(String, Vec<TextLineInfo>)>,
) -> LocalEval {
    let mut state = if fast {
        eval_simple_layer(layer, time, scene_end)
    } else {
        let eval_ctx = EvalContext {
            unit_index: 0,
            unit_count: 1,
            fonts,
            scene_end: Some(scene_end),
            ..EvalContext::default()
        };
        evaluate_layer(layer, time, &eval_ctx).unwrap_or_else(|_| {
            let mut hidden = layer.clone();
            hidden.visible = false;
            hidden
        })
    };

    let mut text_index: i16 = 0;
    if let Some(list) = texts.as_mut() {
        let shown_txt = shown_text_at(layer, time, fonts);
        if let Some(pos) = list.iter().position(|s| s == &shown_txt) {
            text_index = pos as i16;
        } else {
            text_index = list.len() as i16;
            list.push(shown_txt.clone());
        }
        state.text = shown_txt;
    }

    if layer.layer_type == LayerType::Text {
        resize_text_layer(&mut state, fonts);
    }

    let mut line_set_idx: i16 = 0;
    if layer.layer_type == LayerType::Text {
        let lines = shaped_text_lines(&state, fonts);
        let key = lines
            .iter()
            .map(|l| {
                format!(
                    "{}|{}|{}",
                    l.text,
                    (l.width * 10.0).round() as i64,
                    l.soft as u8
                )
            })
            .collect::<Vec<_>>()
            .join("\n");
        if let Some(pos) = line_sets.iter().position(|(k, _)| k == &key) {
            line_set_idx = pos as i16;
        } else {
            line_set_idx = line_sets.len() as i16;
            line_sets.push((key, lines));
        }
    }

    let matrix = local_matrix_of(&state);
    let shown = layer.visible && state.visible;
    let reveal_prog = state
        .extra
        .get("reveal")
        .and_then(|v| v.get("progress"))
        .and_then(Value::as_f64)
        .map(clamp01)
        .unwrap_or(1.0);
    let mut local_alpha = if shown {
        clamp01(state.opacity)
            * if reveal_prog >= 0.999 {
                1.0
            } else {
                reveal_prog
            }
    } else {
        0.0
    };
    let local_smear = if has_smear && shown {
        let diag = finite(state.width, 0.0).hypot(finite(state.height, 0.0));
        effects_at(layer, time)
            .map(|list| {
                list.iter()
                    .filter(|ef| BLUR_EFFECT_KEYS.contains(&ef.effect.as_str()))
                    .map(|ef| {
                        let raw = match ef.effect.as_str() {
                            "directional-blur" => ef
                                .parameters
                                .get("length")
                                .or_else(|| ef.parameters.get("distance"))
                                .and_then(Value::as_f64)
                                .unwrap_or(0.0)
                                .abs(),
                            "zoom-blur" => {
                                ef.parameters
                                    .get("amount")
                                    .and_then(Value::as_f64)
                                    .unwrap_or(0.0)
                                    .abs()
                                    * diag
                                    * 0.5
                            }
                            "spin-blur" => {
                                ef.parameters
                                    .get("angle")
                                    .and_then(Value::as_f64)
                                    .unwrap_or(0.0)
                                    .abs()
                                    .to_radians()
                                    * diag
                                    * 0.5
                            }
                            _ => 0.0,
                        };
                        raw * SMEAR_TO_BLUR
                    })
                    .fold(0.0_f64, f64::max)
            })
            .unwrap_or(0.0)
    } else {
        0.0
    };
    let local_blur = finite(state.blur, 0.0).max(0.0);

    let mut parent_space_box: Option<Rect> = None;
    let mut unit_scale_mult: Option<f64> = None;
    let mut colors = if layer.layer_type == LayerType::Text && state.fill_enabled {
        paint_colors(Some(&state.fill))
    } else {
        Vec::new()
    };

    if shown
        && let Some((mode, unit_count, picks)) = unit_info
        && unit_count > 1
    {
        let mut least = 1.0_f64;
        let mut least_scale = f64::INFINITY;
        let mut union_box: Option<Rect> = None;
        let mut unit_colors: Vec<String> = Vec::new();
        let unit_enum = match mode {
            TextUnitMode::Letters => kino_schema::TextUnit::Letters,
            TextUnitMode::Words => kino_schema::TextUnit::Words,
            TextUnitMode::Lines => kino_schema::TextUnit::Lines,
            TextUnitMode::Layer => kino_schema::TextUnit::Layer,
        };
        for &u_idx in picks {
            let u_ctx = EvalContext {
                unit: Some(unit_enum),
                unit_index: u_idx,
                unit_count,
                fonts,
                scene_end: Some(scene_end),
                ..EvalContext::default()
            };
            let Ok(mut u_state) = evaluate_layer(layer, time, &u_ctx) else {
                continue;
            };
            resize_text_layer(&mut u_state, fonts);
            let u_rev = u_state
                .extra
                .get("reveal")
                .and_then(|v| v.get("progress"))
                .and_then(Value::as_f64)
                .map(clamp01)
                .unwrap_or(1.0);
            let u_op = if !u_state.visible {
                0.0
            } else {
                clamp01(u_state.opacity) * if u_rev >= 0.999 { 1.0 } else { u_rev }
            };
            least = least.min(u_op);
            let u_mat = local_matrix_of(&u_state);
            let um = u_mat.0;
            let u_sc = (um[0] * um[3] - um[1] * um[2]).abs().sqrt();
            least_scale = least_scale.min(u_sc);
            if u_state.fill_enabled {
                for c in paint_colors(Some(&u_state.fill)) {
                    if !unit_colors.contains(&c) {
                        unit_colors.push(c);
                    }
                }
            }
            if let Some(ink) = ink_box(&u_state, fonts) {
                let ub = world_box(&u_mat, ink);
                union_box = Some(match union_box {
                    Some(prev) => Rect::new(
                        prev.x0.min(ub.x0),
                        prev.y0.min(ub.y0),
                        prev.x1.max(ub.x1),
                        prev.y1.max(ub.y1),
                    ),
                    None => ub,
                });
            }
        }
        local_alpha = least;
        if least_scale.is_finite() {
            unit_scale_mult = Some(least_scale);
        }
        if union_box.is_some() {
            parent_space_box = union_box;
        }
        if !unit_colors.is_empty() {
            colors = unit_colors;
        }
    }

    let local_box = if layer.layer_type == LayerType::Text {
        ink_box(&state, fonts).unwrap_or_else(|| {
            Rect::new(
                0.0,
                0.0,
                finite(state.width, 0.0),
                finite(state.height, 0.0),
            )
        })
    } else {
        Rect::new(
            0.0,
            0.0,
            finite(state.width, 0.0),
            finite(state.height, 0.0),
        )
    };

    let luma =
        if !matches!(layer.layer_type, LayerType::Image | LayerType::Video) && state.fill_enabled {
            match &state.fill {
                Paint::Solid(hex) => {
                    hex_rgba(hex).map_or(f32::NAN, |c| luminance([c[0], c[1], c[2]]) as f32)
                }
                Paint::Gradient(_) => f32::NAN,
            }
        } else {
            f32::NAN
        };

    LocalEval {
        local_matrix: matrix,
        local_alpha,
        local_blur,
        local_smear,
        local_box,
        parent_space_box,
        unit_scale_mult,
        luma,
        colors,
        text_index,
        line_set: line_set_idx,
        visible: shown,
        z: finite(state.z, 0.0),
        tilt: Some(TiltState {
            rotate_x: state.rotate_x.unwrap_or(0.0),
            rotate_y: state.rotate_y.unwrap_or(0.0),
            ..TiltState::default()
        })
        .filter(has_tilt),
        width: finite(state.width, 0.0),
        height: finite(state.height, 0.0),
    }
}

fn source_of(layer: &Layer, by_id: &HashMap<&str, &Layer>, scene_id: &str) -> ItemSource {
    if layer.extra.get("sceneBackground").and_then(Value::as_bool) == Some(true)
        || layer.id == BACKGROUND_OWNER_ID
    {
        return ItemSource {
            layer_id: BACKGROUND_OWNER_ID.to_string(),
            scene_id: scene_id.to_string(),
            scene_background: true,
            ..ItemSource::default()
        };
    }
    let comp_path = layer
        .extra
        .get("componentPath")
        .and_then(Value::as_str)
        .map(String::from);
    let comp_owner = layer
        .extra
        .get("componentOwnerId")
        .and_then(Value::as_str)
        .map(String::from);
    if comp_path.is_none() && comp_owner.is_none() {
        return ItemSource {
            layer_id: layer.id.clone(),
            scene_id: scene_id.to_string(),
            ..ItemSource::default()
        };
    }
    let mut src_scene = layer
        .extra
        .get("componentSourceSceneId")
        .and_then(Value::as_str)
        .map(String::from);
    let mut parent = layer
        .parent_id
        .as_deref()
        .and_then(|id| by_id.get(id).copied());
    while src_scene.is_none() {
        let Some(p) = parent else { break };
        src_scene = p
            .extra
            .get("componentSourceSceneId")
            .and_then(Value::as_str)
            .map(String::from);
        parent = p.parent_id.as_deref().and_then(|id| by_id.get(id).copied());
    }
    let comp_bg = layer
        .extra
        .get("componentBackground")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    if comp_bg {
        let owner = comp_owner.unwrap_or_else(|| layer.id.clone());
        return ItemSource {
            layer_id: owner.clone(),
            scene_id: scene_id.to_string(),
            instance_id: Some(owner),
            component_background: true,
            ..ItemSource::default()
        };
    }
    if let Some(path) = comp_path {
        let src_layer = path.rsplit('/').next().unwrap_or(&layer.id).to_string();
        return ItemSource {
            layer_id: src_layer,
            scene_id: src_scene.unwrap_or_else(|| scene_id.to_string()),
            instance_id: comp_owner,
            component_path: Some(path),
            ..ItemSource::default()
        };
    }
    let owner = comp_owner.unwrap_or_else(|| layer.id.clone());
    ItemSource {
        layer_id: owner.clone(),
        scene_id: scene_id.to_string(),
        instance_id: Some(owner),
        ..ItemSource::default()
    }
}

fn unit_spread(layer: &Layer, anim: &TimedAnimation, fonts: Option<&FontRegistry>) -> f64 {
    if layer.layer_type != LayerType::Text {
        return 0.0;
    }
    let unit = anim.unit.unwrap_or(TextUnit::Layer);
    if unit == TextUnit::Layer {
        return 0.0;
    }
    let stagger = anim.stagger.unwrap_or(0.0);
    let has_delays = anim.delays.as_ref().is_some_and(|d| !d.is_empty());
    if stagger <= 0.0 && !has_delays {
        return 0.0;
    }
    let mode = match unit {
        TextUnit::Letters => TextUnitMode::Letters,
        TextUnit::Words => TextUnitMode::Words,
        TextUnit::Lines => TextUnitMode::Lines,
        TextUnit::Layer => TextUnitMode::Layer,
    };
    let count = if let Some(reg) = fonts {
        let mut base = layer.clone();
        resize_text_layer(&mut base, fonts);
        let input = to_text_layout_input(&base);
        layout_text(&input, reg)
            .map(|shaped| text_units(&shaped, mode).len())
            .unwrap_or(1)
    } else {
        match unit {
            TextUnit::Words => layer.text.split_whitespace().count(),
            TextUnit::Letters => layer.text.chars().count(),
            TextUnit::Lines => layer.text.lines().count(),
            TextUnit::Layer => 1,
        }
    }
    .max(1);
    if has_delays
        || !matches!(
            anim.order,
            None | Some(kino_schema::TextUnitOrder::Forward)
                | Some(kino_schema::TextUnitOrder::Reverse)
        )
    {
        return total_unit_delay(anim, count);
    }
    if count < 2 {
        return 0.0;
    }
    unit_delay(anim, count - 1, count)
        .max(unit_delay(anim, 0, count))
        .max(0.0)
}

/// The rows `cut_out` keeps of where its subject is: scene second, left, top, right, bottom in
/// shares of the layer's box.
fn subject_path(layer: &Layer) -> Vec<[f64; 5]> {
    let rows = layer.extra.get("subjectPath");
    rows.and_then(|rows| serde_json::from_value(rows.clone()).ok())
        .unwrap_or_default()
}

/// Where the subject is at a time of the scene, straight between the rows of its path.
fn subject_at(path: &[[f64; 5]], time: f64) -> Option<[f64; 4]> {
    let after = path.partition_point(|row| row[0] < time);
    let to = path.get(after).or(path.last())?;
    let from = &path[after.saturating_sub(1)];
    let share = ((time - from[0]) / (to[0] - from[0]).max(1e-6)).clamp(0.0, 1.0);
    Some(std::array::from_fn(|i| {
        from[i + 1] + (to[i + 1] - from[i + 1]) * share
    }))
}

/// Builds the unified `CheckView` for `scene_id` in `document`, expanding linked components,
/// evaluating layers in parallel with `rayon`, and caching unchanged intervals via `stillKey`.
pub fn create_check_view(
    document: &Document,
    scene_id: &str,
    options: &CheckViewOptions<'_>,
) -> Result<CheckView, QualityError> {
    let source = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| QualityError::SceneNotFound(scene_id.to_string()))?;

    let expand_opts = ExpandComponentsOptions {
        fonts: options.fonts,
        camera: true,
        ..ExpandComponentsOptions::default()
    };
    let mut expanded = expand_components(document, scene_id, &expand_opts)?;
    let (eyes, seen): (Vec<Layer>, Vec<Layer>) =
        (expanded.layers.into_iter()).partition(|l| l.layer_type == LayerType::Camera);
    expanded.layers = seen;
    let visual_layers: Vec<&Layer> = expanded
        .layers
        .iter()
        .filter(|l| l.layer_type != LayerType::Audio)
        .collect();

    let duration = finite(expanded.duration, 1.0).max(0.05);
    let mut rate = options.fps.unwrap_or(DEFAULT_FPS);
    if options.fps.is_none()
        && visual_layers.len() * ((duration * rate).floor() as usize + 1) > MAX_EVALUATIONS
    {
        rate = 15.0;
    }
    let count = (duration * rate + 1e-6).floor() as usize + 1;
    let times: Vec<f64> = (0..count)
        .map(|i| (i as f64 / rate).min(duration))
        .collect();

    let by_id_map: HashMap<&str, &Layer> =
        expanded.layers.iter().map(|l| (l.id.as_str(), l)).collect();

    // Phase 1: Paint order (parents before children) and mask resolution.
    let mut children: HashMap<Option<&str>, Vec<&Layer>> = HashMap::new();
    for layer in &visual_layers {
        let p = layer
            .parent_id
            .as_deref()
            .filter(|pid| by_id_map.contains_key(pid));
        children.entry(p).or_default().push(*layer);
    }

    let mut owned_bg: Option<Layer> = None;
    let mut order_indices: Vec<Option<usize>> = Vec::with_capacity(visual_layers.len() + 1);
    if expanded.background_enabled {
        let mut bg = background_layer(&expanded);
        bg.role = Some(LayerRole::Background);
        bg.extra
            .insert("sceneBackground".to_string(), Value::Bool(true));
        owned_bg = Some(bg);
        order_indices.push(None); // Sentinel for background
    }

    let layer_idx_map: HashMap<&str, usize> = expanded
        .layers
        .iter()
        .enumerate()
        .map(|(i, l)| (l.id.as_str(), i))
        .collect();

    fn visit<'a>(
        parent_id: Option<&'a str>,
        depth: usize,
        children: &HashMap<Option<&'a str>, Vec<&'a Layer>>,
        idx_map: &HashMap<&'a str, usize>,
        out: &mut Vec<Option<usize>>,
    ) {
        if depth > 64 {
            return;
        }
        if let Some(list) = children.get(&parent_id) {
            for layer in list {
                if let Some(&idx) = idx_map.get(layer.id.as_str()) {
                    out.push(Some(idx));
                }
                visit(Some(layer.id.as_str()), depth + 1, children, idx_map, out);
            }
        }
    }
    visit(None, 0, &children, &layer_idx_map, &mut order_indices);

    let ordered_layers: Vec<&Layer> = order_indices
        .iter()
        .filter_map(|slot| match slot {
            None => owned_bg.as_ref(),
            Some(idx) => expanded.layers.get(*idx),
        })
        .collect();

    let mut mask_of: HashMap<&str, String> = HashMap::new();
    let mut group_mask_of: HashMap<&str, String> = HashMap::new();
    let mut inverted_masks: HashSet<&str> = HashSet::new();
    for (parent_id, siblings) in &children {
        let parent = parent_id.and_then(|pid| by_id_map.get(pid).copied());
        let group_mask = if parent.is_some_and(|p| p.is_mask_group) {
            siblings.iter().position(|l| l.is_mask)
        } else {
            None
        };
        if let (Some(pid), Some(gm)) = (parent_id, group_mask) {
            group_mask_of.insert(pid, siblings[gm].id.clone());
        }
        for (idx, layer) in siblings.iter().enumerate() {
            if layer.is_mask
                && mask_style(layer, if group_mask.is_some() { parent } else { None }).0
            {
                inverted_masks.insert(layer.id.as_str());
            }
            let mask_layer = if let Some(gm) = group_mask {
                if idx > gm { Some(siblings[gm]) } else { None }
            } else if idx > 0 && siblings[idx - 1].is_mask {
                Some(siblings[idx - 1])
            } else {
                None
            };
            if let Some(m) = mask_layer
                && !inverted_masks.contains(m.id.as_str())
            {
                mask_of.insert(layer.id.as_str(), m.id.clone());
            }
        }
    }

    // Phase 2: Precompute flattened animations and local evaluations in parallel across layers.
    let fonts_opt = options.fonts;
    let reuse = options.reuse;

    type LayerLocalEntry = (
        Vec<AnimationTreeEntry>,
        Vec<LocalEval>,
        Vec<Vec<TextLineInfo>>,
        Option<Vec<String>>,
    );
    let per_layer_local: Vec<LayerLocalEntry> =
        ordered_layers
            .par_iter()
            .map(|layer| {
                let flat = animation_tree_entries(&layer.animations, true, false).unwrap_or_default();
                let windows = if reuse {
                    change_windows(layer, &flat)
                } else {
                    None
                };
                let fast = can_fast_eval(layer);
                let has_smear = layer.animations.iter().any(|a| {
                    is_animation_enabled(a)
                        && matches!(a, Animation::Effect(e) if BLUR_EFFECT_KEYS.contains(&e.effect.as_str()))
                });
                let changes = has_text_changes(layer);
                let mut texts: Option<Vec<String>> = if changes { Some(Vec::new()) } else { None };
                let mut line_sets_map: Vec<(String, Vec<TextLineInfo>)> = Vec::new();
                let unit_plan: Option<(TextUnitMode, usize, Vec<usize>)> = per_unit_mode_of(layer)
                    .map(|mode| {
                        let unit_count = if let Some(reg) = fonts_opt {
                            let mut base = (*layer).clone();
                            resize_text_layer(&mut base, fonts_opt);
                            let input = to_text_layout_input(&base);
                            layout_text(&input, reg)
                                .map(|shaped| text_units(&shaped, mode).len())
                                .unwrap_or(1)
                        } else {
                            match mode {
                                TextUnitMode::Letters => {
                                    layer.text.chars().filter(|c| !c.is_whitespace()).count()
                                }
                                TextUnitMode::Words => layer.text.split_whitespace().count(),
                                TextUnitMode::Lines => layer.text.lines().count(),
                                TextUnitMode::Layer => 1,
                            }
                        }
                        .max(1);
                        let picks = sampled_unit_indices(unit_count);
                        (mode, unit_count, picks)
                    });
                let unit_info = unit_plan
                    .as_ref()
                    .map(|(m, c, p)| (*m, *c, p.as_slice()));

                let mut still_cache: HashMap<u64, LocalEval> = HashMap::new();
                let mut evals = Vec::with_capacity(count);
                for &t in &times {
                    if let Some(sk) = still_key(layer, windows.as_deref(), t, duration) {
                        if let Some(cached) = still_cache.get(&sk) {
                            evals.push(cached.clone());
                            continue;
                        }
                        let val = eval_local_state(
                            layer,
                            t,
                            duration,
                            fonts_opt,
                            fast,
                            has_smear,
                            unit_info,
                            &mut texts,
                            &mut line_sets_map,
                        );
                        still_cache.insert(sk, val.clone());
                        evals.push(val);
                    } else {
                        evals.push(eval_local_state(
                            layer,
                            t,
                            duration,
                            fonts_opt,
                            fast,
                            has_smear,
                            unit_info,
                            &mut texts,
                            &mut line_sets_map,
                        ));
                    }
                }

                let line_sets: Vec<Vec<TextLineInfo>> =
                    line_sets_map.into_iter().map(|(_, ls)| ls).collect();

                (flat, evals, line_sets, texts)
            })
            .collect();

    // Build parent index lookup in paint order (parents always have index < child).
    let order_pos: HashMap<&str, usize> = ordered_layers
        .iter()
        .enumerate()
        .map(|(z, l)| (l.id.as_str(), z))
        .collect();
    let parent_indices: Vec<Option<usize>> = ordered_layers
        .iter()
        .map(|l| {
            l.parent_id
                .as_deref()
                .and_then(|pid| order_pos.get(pid).copied())
        })
        .collect();

    // What the scene's camera shows of each layer is where the checks look; a flat layer, and all
    // in it, stays on the canvas.
    let rig = (document.scenes.iter())
        .find(|s| s.id == scene_id)
        .filter(|s| (s.layers.iter()).any(|l| l.layer_type == LayerType::Camera && l.visible));
    let cameras: Vec<Option<CameraState>> = (times.iter())
        .map(|t| scene_camera(rig?, *t, fonts_opt).ok().flatten())
        .collect();
    // A nested scene with a camera of its own is a place inside this one: the camera at each time.
    let lenses: Vec<Option<Vec<Option<CameraState>>>> = (ordered_layers.iter())
        .map(|layer| {
            let own = || (eyes.iter()).filter(|e| e.parent_id.as_deref() == Some(&layer.id));
            if !is_nested_scene(layer) || own().next().is_none() {
                return None;
            }
            let size = (layer.width, layer.height);
            let at = |t: &f64| nested_camera(own(), size, *t, fonts_opt).ok().flatten();
            Some(times.iter().map(at).collect())
        })
        .collect();
    // Whether a camera moves the layer, and the nested place it is in.
    let mut in_room = Vec::with_capacity(ordered_layers.len());
    let mut place_of: Vec<Option<usize>> = Vec::with_capacity(ordered_layers.len());
    for (z, layer) in ordered_layers.iter().enumerate() {
        let place = parent_indices[z].filter(|pz| lenses[*pz].is_some());
        let around: bool = parent_indices[z].is_none_or(|pz| place.is_some() || in_room[pz]);
        let behind = layer.extra.get("componentBackground") == Some(&Value::Bool(true));
        let behind = layer.id == BACKGROUND_OWNER_ID || (place.is_some() && behind);
        in_room.push(around && !layer.flat && !behind);
        place_of.push(place.or_else(|| parent_indices[z].and_then(|pz| place_of[pz])));
    }
    // A place a program draws is all around the camera: wherever that looks, it fills the picture.
    let drawn_place: Vec<bool> = (ordered_layers.iter())
        .map(|layer| {
            layer.animations.iter().any(|animation| match animation {
                Animation::Effect(e) => {
                    e.enabled != Some(false)
                        && e.code.as_deref().is_some_and(kino_program::is_place)
                }
                _ => false,
            })
        })
        .collect();

    // Phase 3: Parallelize world-transform & opacity propagation across timestamps using `rayon`.
    // For each timestamp `t_idx`, iterate items in paint order (0..num_items).
    let num_items = ordered_layers.len();
    #[derive(Clone, Copy)]
    struct WorldSample {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
        opacity: f32,
        scale: f32,
        blur: f32,
        turn: f32,
        luma: f32,
    }

    let world_by_time: Vec<Vec<WorldSample>> = (0..count)
        .into_par_iter()
        .map(|t_idx| {
            let mut matrices = vec![Affine2D::IDENTITY; num_items];
            let mut alphas = vec![0.0_f64; num_items];
            let mut blurs = vec![0.0_f64; num_items];
            let mut depths = vec![0.0_f64; num_items];
            let mut out = Vec::with_capacity(num_items);

            for z in 0..num_items {
                let local = &per_layer_local[z].1[t_idx];
                let lens = |z: usize| lenses[z].as_ref().and_then(|at| at[t_idx].as_ref());
                let (p_mat, p_depth) = match parent_indices[z] {
                    Some(pz) if lens(pz).is_none() => (matrices[pz], depths[pz]),
                    // What is in a place is laid out in the place's own scene.
                    _ => (Affine2D::IDENTITY, 0.0),
                };
                let (p_alpha, p_blur) =
                    parent_indices[z].map_or((1.0, 0.0), |pz| (alphas[pz], blurs[pz]));
                let world_mat = p_mat.multiply(local.local_matrix);
                let alpha = if local.visible && p_alpha > 0.0 {
                    p_alpha * local.local_alpha
                } else {
                    0.0
                };
                let blur = p_blur + local.local_blur;
                matrices[z] = world_mat;
                alphas[z] = alpha;
                blurs[z] = blur;

                let corners = match local.parent_space_box {
                    Some(pbox) => world_corners(&p_mat, pbox),
                    None => world_corners(&world_mat, local.local_box),
                };
                let mut wb = box_of(&corners);
                depths[z] = local.z + p_depth;
                let m = world_mat.0;
                let pm = p_mat.0;
                let p_scale = (pm[0] * pm[3] - pm[1] * pm[2]).abs().sqrt();
                let scale = match local.unit_scale_mult {
                    Some(us) => p_scale * us,
                    None => (m[0] * m[3] - m[1] * m[2]).abs().sqrt(),
                };
                let blur = p_blur + local.local_blur + local.local_smear * scale;
                blurs[z] = blur;
                let mut turn = m[1].atan2(m[0]);
                let mut drawn_opacity = if ordered_layers[z].is_mask {
                    0.0
                } else {
                    alpha
                };
                let (mut scale, mut blur) = (scale, blur);
                // Through the camera of the place it is in, then of the place that one is in, and
                // last through the scene's own.
                let (mut at, mut corners) = (z, corners);
                loop {
                    let (mut place, mut moved) = (place_of[at], in_room[at]);
                    // A place whose camera is off is a plain group.
                    while let Some(off) = place.filter(|pz| lens(*pz).is_none()) {
                        moved &= in_room[off];
                        place = place_of[off];
                    }
                    let (camera, size) = match place {
                        Some(pz) => (
                            lens(pz),
                            (ordered_layers[pz].width, ordered_layers[pz].height),
                        ),
                        None => (cameras[t_idx].as_ref(), (expanded.width, expanded.height)),
                    };
                    if camera.is_some() && moved && at == z && drawn_place[z] {
                        (wb, turn) = (Rect::new(0.0, 0.0, size.0, size.1), 0.0);
                    } else if let Some(camera) = camera.filter(|_| moved) {
                        let state = &per_layer_local[at].1[t_idx];
                        let middle =
                            matrices[at].transform_point(state.width * 0.5, state.height * 0.5);
                        let (middle, tilt) = ([middle.x, middle.y], state.tilt.as_ref());
                        match through_camera(camera, size, corners, middle, depths[at], tilt) {
                            Some((rect, larger, slant, soft)) => {
                                (wb, turn) = (rect, slant);
                                scale *= larger;
                                blur = blur * larger + soft;
                            }
                            None => {
                                drawn_opacity = 0.0;
                                break;
                            }
                        }
                    }
                    // Its picture lies on the box of the place's layer.
                    let Some(pz) = place else { break };
                    let m = matrices[pz].0;
                    let size = (m[0] * m[3] - m[1] * m[2]).abs().sqrt();
                    corners = world_corners(&matrices[pz], wb);
                    wb = box_of(&corners);
                    (scale, blur) = (scale * size, blur * size);
                    turn += m[1].atan2(m[0]);
                    at = pz;
                }

                out.push(WorldSample {
                    x0: wb.x0 as f32,
                    y0: wb.y0 as f32,
                    x1: wb.x1 as f32,
                    y1: wb.y1 as f32,
                    opacity: drawn_opacity as f32,
                    scale: scale as f32,
                    blur: blur as f32,
                    turn: turn as f32,
                    luma: local.luma,
                });
            }
            out
        })
        .collect();

    // Transpose into dense per-item sample arrays and assemble ViewItems.
    let mut items: Vec<ViewItem> = Vec::with_capacity(num_items);
    for (z, layer) in ordered_layers.iter().enumerate() {
        let (ref flat, ref local_evals, ref line_sets, ref texts) = per_layer_local[z];
        let is_text_layer = layer.layer_type == LayerType::Text;
        let is_media = matches!(layer.layer_type, LayerType::Image | LayerType::Video);

        let mut clip_ids = Vec::new();
        let mut cur_parent = layer
            .parent_id
            .as_deref()
            .and_then(|pid| by_id_map.get(pid).copied());
        while let Some(p) = cur_parent {
            if clip_ids.len() >= 64 {
                break;
            }
            if p.clip_content && p.layer_type == LayerType::Group {
                clip_ids.push(p.id.clone());
            }
            cur_parent = p
                .parent_id
                .as_deref()
                .and_then(|pid| by_id_map.get(pid).copied());
        }
        if let Some(mid) = mask_of.get(layer.id.as_str()) {
            clip_ids.push(mid.clone());
        }

        let fill = if layer.fill_enabled {
            Some(layer.fill.clone())
        } else {
            None
        };
        let keyed = is_media
            && flat.iter().any(
                |e| matches!(&e.animation, Animation::Effect(ef) if ef.effect == "color-remover"),
            );
        let sw = stroke_weight(layer);
        let painted =
            is_media || fill.as_ref().is_some_and(|f| fill_alpha(f, false) > 0.05) || sw > 0.0;
        // In a room, what hides what goes by depth, and a turned floor fills only part of its box.
        let seen_at =
            |z: usize| in_room[z] && (place_of[z].is_some() || cameras.iter().any(Option::is_some));
        // The background of a place lies on the place's own layer.
        let by_depth = seen_at(z) || (!in_room[z] && place_of[z].is_some_and(seen_at));
        let opaque = !by_depth
            && ((is_media && !keyed) || fill.as_ref().is_some_and(|f| fill_alpha(f, true) >= 0.5));
        let paint_alpha = if !is_media {
            fill.as_ref().map(|f| fill_alpha(f, true))
        } else {
            None
        };

        let mut x0 = Vec::with_capacity(count);
        let mut y0 = Vec::with_capacity(count);
        let mut x1 = Vec::with_capacity(count);
        let mut y1 = Vec::with_capacity(count);
        let mut opacity = Vec::with_capacity(count);
        let mut scale = Vec::with_capacity(count);
        let mut blur = Vec::with_capacity(count);
        let mut turn = Vec::with_capacity(count);
        let mut luma = Vec::with_capacity(count);
        let mut colors = if is_text_layer {
            Some(Vec::with_capacity(count))
        } else {
            None
        };
        let mut text_index = if texts.is_some() {
            Some(Vec::with_capacity(count))
        } else {
            None
        };
        let mut line_set = if is_text_layer {
            Some(Vec::with_capacity(count))
        } else {
            None
        };

        for t_idx in 0..count {
            let ws = world_by_time[t_idx][z];
            x0.push(ws.x0);
            y0.push(ws.y0);
            x1.push(ws.x1);
            y1.push(ws.y1);
            opacity.push(ws.opacity);
            scale.push(ws.scale);
            blur.push(ws.blur);
            turn.push(ws.turn);
            luma.push(ws.luma);
            if let Some(c) = &mut colors {
                c.push(local_evals[t_idx].colors.clone());
            }
            if let Some(ti) = &mut text_index {
                ti.push(local_evals[t_idx].text_index);
            }
            if let Some(ls) = &mut line_set {
                ls.push(local_evals[t_idx].line_set);
            }
        }

        let cutout_of = layer
            .extra
            .get("cutoutOf")
            .and_then(Value::as_str)
            .map(String::from);
        let background_of = (layer.extra.get("backgroundOf"))
            .and_then(Value::as_str)
            .map(String::from);
        // `cut_out` writes it in shares of the layer's box: left, top, right, bottom.
        let subject_box = layer.extra.get("subjectBox").and_then(|v| {
            let a = v.as_array()?;
            if a.len() == 4 {
                Some([
                    a[0].as_f64()?,
                    a[1].as_f64()?,
                    a[2].as_f64()?,
                    a[3].as_f64()?,
                ])
            } else {
                None
            }
        });
        let subject_samples = if cutout_of.is_some() {
            if let Some(sb) = subject_box {
                let mut sx0 = Vec::with_capacity(count);
                let mut sy0 = Vec::with_capacity(count);
                let mut sx1 = Vec::with_capacity(count);
                let mut sy1 = Vec::with_capacity(count);
                let path = subject_path(layer);
                for (frame_samples, time) in world_by_time.iter().zip(&times).take(count) {
                    let ws = frame_samples[z];
                    let sb = subject_at(&path, *time).unwrap_or(sb);
                    let w = ws.x1 - ws.x0;
                    let h = ws.y1 - ws.y0;
                    sx0.push(ws.x0 + w * sb[0] as f32);
                    sy0.push(ws.y0 + h * sb[1] as f32);
                    sx1.push(ws.x0 + w * sb[2] as f32);
                    sy1.push(ws.y0 + h * sb[3] as f32);
                }
                Some(SubjectSamples {
                    x0: sx0,
                    y0: sy0,
                    x1: sx1,
                    y1: sy1,
                })
            } else {
                None
            }
        } else {
            None
        };

        let wrap_widths = if is_text_layer && line_sets.iter().any(|ls| ls.iter().any(|l| l.soft)) {
            let fs = finite(layer.font_size, 48.0).max(1.0);
            let char_w = fs * 0.56 + finite(layer.letter_spacing, 0.0) * fs / 100.0;
            let one_line = (layer.text.trim().chars().count() as f64 * char_w).ceil() + 4.0;
            Some(WrapWidths {
                one_line,
                balanced: (one_line * 0.55).ceil() + 4.0,
                lines: 2,
            })
        } else {
            None
        };

        let kind_str = if layer.layer_type == LayerType::Component {
            "group".to_string()
        } else {
            layer.layer_type.as_str().to_string()
        };
        let is_scene_bg = layer
            .extra
            .get("sceneBackground")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let role = role_str(layer.role).map(String::from).or_else(|| {
            if layer
                .extra
                .get("componentBackground")
                .and_then(Value::as_bool)
                .unwrap_or(false)
            {
                Some("background".to_string())
            } else {
                None
            }
        });

        items.push(ViewItem {
            id: layer.id.clone(),
            name: if layer.name.is_empty() {
                layer.id.clone()
            } else {
                layer.name.clone()
            },
            kind: kind_str,
            role,
            perpetual: layer.perpetual == Some(true),
            in_room: by_depth,
            scene_camera: layer
                .extra
                .get("sceneCamera")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            loops: flat.iter().any(|e| loops(&e.animation)),
            allow_overlap: layer.allow_overlap == Some(true),
            blend_mode: if layer.blend_mode.is_empty() {
                "normal".to_string()
            } else {
                layer.blend_mode.clone()
            },
            move_id: layer.move_ref.as_ref().map(|m| m.instance.clone()),
            overlay: layer.move_ref.as_ref().is_some_and(|m| m.part == "overlay"),
            cutout_of,
            background_of,
            subject_box,
            z,
            parent_id: layer
                .parent_id
                .as_deref()
                .filter(|pid| by_id_map.contains_key(pid))
                .map(String::from),
            clip_ids,
            mask_id: group_mask_of.get(layer.id.as_str()).cloned(),
            is_mask: layer.is_mask,
            mask_invert: inverted_masks.contains(layer.id.as_str()),
            text: if is_text_layer {
                Some(layer.text.clone())
            } else {
                None
            },
            texts: texts.clone(),
            counter: is_text_layer
                && layer
                    .animations
                    .iter()
                    .any(|a| matches!(a, Animation::Counter(_))),
            font_size: if is_text_layer {
                Some(finite(layer.font_size, 48.0))
            } else {
                None
            },
            font_weight: if is_text_layer {
                Some(finite(layer.font_weight, 400.0))
            } else {
                None
            },
            font_family: if is_text_layer {
                Some(layer.font_family.clone())
            } else {
                None
            },
            text_align: if is_text_layer {
                Some(match layer.text_align {
                    TextAlign::Left => "left".to_string(),
                    TextAlign::Center => "center".to_string(),
                    TextAlign::Right => "right".to_string(),
                })
            } else {
                None
            },
            letter_spacing: if is_text_layer {
                Some(finite(layer.letter_spacing, 0.0))
            } else {
                None
            },
            text_case: if is_text_layer {
                Some(match layer.text_case {
                    TextCase::Normal => "normal".to_string(),
                    TextCase::Upper => "upper".to_string(),
                    TextCase::Lower => "lower".to_string(),
                })
            } else {
                None
            },
            scene_background: is_scene_bg,
            fill,
            painted,
            opaque,
            keyed,
            paint_alpha,
            stroke: if sw > 0.0 {
                Some(ItemStroke {
                    paint: Some(layer.stroke.clone()),
                    width: sw,
                })
            } else {
                None
            },
            drawn: drawn_of(layer),
            doodle_from: doodle_from_of(layer),
            shadow: layer.shadow.as_ref().map(|sh| ItemShadow {
                blur: finite(sh.blur, 0.0),
                x: finite(sh.x, 0.0),
                y: finite(sh.y, 0.0),
                color: Some(sh.color.clone()),
            }),
            blur: finite(layer.blur, 0.0),
            radius: finite(layer.radius, 0.0),
            rest_width: finite(layer.width, 0.0),
            rest_height: finite(layer.height, 0.0),
            rest_x: finite(layer.x, 0.0),
            text_resize: if is_text_layer {
                Some(match layer.text_resize {
                    TextResize::Fixed => "fixed".to_string(),
                    TextResize::Height => "height".to_string(),
                    TextResize::WidthHeight => "width-height".to_string(),
                })
            } else {
                None
            },
            src: if is_media && !layer.src.is_empty() {
                Some(layer.src.clone())
            } else {
                None
            },
            ui_zoom: if layer.layer_type == LayerType::Video && layer.ui_zoom.unwrap_or(1.0) > 1.0 {
                layer.ui_zoom
            } else {
                None
            },
            font: font_facts_for(layer, fonts_opt),
            line_sets: if is_text_layer {
                Some(line_sets.clone())
            } else {
                None
            },
            wrap_widths,
            source: source_of(layer, &by_id_map, scene_id),
            samples: ItemSamples {
                x0,
                y0,
                x1,
                y1,
                opacity,
                scale,
                blur,
                turn,
                luma,
                colors,
                text_index,
                line_set,
                moving: None,
                flicker_hz: None,
                flicker: None,
                subject: subject_samples,
            },
        });
    }

    // Phase 4: Collect tweens, effects, behaviors, retimes.
    let source_moves = source.moves.as_deref().unwrap_or(&[]);
    let move_ids: Vec<&str> = source_moves.iter().map(|m| m.id.as_str()).collect();
    let carry_ids: Vec<&str> = source_moves
        .iter()
        .filter(|m| m.name == "carry")
        .map(|m| m.id.as_str())
        .collect();

    let mut tweens: Vec<ViewTween> = Vec::new();
    let mut tweens_by_item: HashMap<String, Vec<usize>> = HashMap::new();
    let mut effects: Vec<ViewEffect> = Vec::new();
    let mut behaviors: Vec<ViewBehavior> = Vec::new();
    let mut retimes: Vec<ViewRetime> = Vec::new();

    for (z, layer) in ordered_layers.iter().enumerate() {
        let item = &items[z];
        let flat = &per_layer_local[z].0;

        let source_flat: Option<Vec<AnimationTreeEntry>> =
            item.source.component_path.as_ref().and_then(|_| {
                document
                    .scenes
                    .iter()
                    .find(|s| s.id == item.source.scene_id)
                    .and_then(|s| s.layers.iter().find(|l| l.id == item.source.layer_id))
                    .and_then(|l| animation_tree_entries(&l.animations, true, false).ok())
            });

        for (pos, entry) in flat.iter().enumerate() {
            let anim = &entry.animation;
            if matches!(anim, Animation::Composed(_)) {
                continue;
            }
            let start = finite(anim.start(), 0.0);
            let length = match anim {
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                    finite(t.duration, 0.0).max(0.0)
                }
                Animation::Effect(e) => finite(e.duration, 0.0).max(0.0),
                Animation::Counter(c) => finite(c.duration, 0.0).max(0.0),
                _ => 0.0,
            };
            let end = match anim {
                Animation::Effect(e) if runs_on(e) => (start + length).max(duration),
                _ => start + length,
            };

            if let Animation::Effect(e) = anim {
                let kind = definition_of(e).ok().map(|d| d.kind);
                let hold = e.keep_still.unwrap_or(kino_schema::KeepStill::Both);
                let hold_before = kind == Some(EffectKind::Ranged)
                    && matches!(
                        hold,
                        kino_schema::KeepStill::Start | kino_schema::KeepStill::Both
                    );
                let hold_after = kind == Some(EffectKind::Value)
                    || (kind == Some(EffectKind::Ranged)
                        && matches!(
                            hold,
                            kino_schema::KeepStill::End | kino_schema::KeepStill::Both
                        ));
                effects.push(ViewEffect {
                    item_id: item.id.clone(),
                    animation_id: Some(e.id.clone()),
                    name: Some(e.name.clone()),
                    effect: e.effect.clone(),
                    start,
                    end,
                    hold_before,
                    hold_after,
                    from: e.from.clone().unwrap_or_default(),
                    to: e.to.clone(),
                    loops: (e.code.as_deref()).is_some_and(|code| {
                        ["for", "while", "loop"].iter().any(|w| code.contains(w))
                    }),
                    see_through: (e.code.as_deref()).is_some_and(|code| {
                        kino_program::check(code).is_ok_and(|header| header.see_through)
                    }),
                    place: e.code.as_deref().is_some_and(kino_program::is_place),
                });
            }

            // Wiggle / oscillate behaviors on timed or effect animations.
            let behavior_opt = match anim {
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t.behavior.as_ref(),
                Animation::Effect(e) => e.behavior.as_ref(),
                _ => None,
            };
            if let Some(beh) = behavior_opt {
                if let Some(w) = &beh.wiggle {
                    let amt = amount_xy_max(&w.amount);
                    if amt > 0.0 {
                        behaviors.push(ViewBehavior {
                            item_id: item.id.clone(),
                            animation_id: Some(anim.id().to_string()),
                            kind: "wiggle".to_string(),
                            start,
                            end,
                            amount: amt,
                            rate: finite(w.rate.unwrap_or(2.0), 2.0),
                            decay: finite(w.decay.unwrap_or(0.0), 0.0),
                        });
                    }
                }
                if let Some(o) = &beh.oscillate {
                    let amt = amount_xy_max(&o.amount);
                    if amt > 0.0 {
                        behaviors.push(ViewBehavior {
                            item_id: item.id.clone(),
                            animation_id: Some(anim.id().to_string()),
                            kind: "oscillate".to_string(),
                            start,
                            end,
                            amount: amt,
                            rate: 1.0 / finite(o.period.unwrap_or(1.0), 1.0).max(1e-3),
                            decay: finite(o.decay.unwrap_or(0.0), 0.0),
                        });
                    }
                }
            }

            if let Animation::In(t) | Animation::Out(t) | Animation::Custom(t) = anim
                && let Some(to_speed) = t.to.get("speed").and_then(Value::as_f64)
            {
                retimes.push(ViewRetime {
                    item_id: item.id.clone(),
                    start,
                    end,
                    from: t.from.get("speed").and_then(Value::as_f64),
                    to: to_speed,
                });
            }

            let keys = animation_keys(anim);
            if keys.iter().all(|k| {
                matches!(
                    k.as_str(),
                    "volume" | "speed" | "clipTime" | "lowpass" | "highpass"
                )
            }) {
                continue;
            }
            if let Animation::Effect(e) = anim
                && (BLUR_EFFECT_KEYS.contains(&e.effect.as_str())
                    || EDGE_EFFECT_KEYS.contains(&e.effect.as_str()))
            {
                continue;
            }
            if steady_effect(anim) {
                continue;
            }

            let (
                spread,
                easing_spec,
                intensity,
                unit_str,
                stagger,
                text_clip,
                preset_id,
                delays,
                discrete_str,
                from_keys,
                to_keys,
                kind_str,
            ) = match anim {
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                    let kind = match anim {
                        Animation::In(_) => "in".to_string(),
                        Animation::Out(_) => "out".to_string(),
                        _ => match t.preset.as_ref().map(|p| p.mode.as_str()) {
                            Some("in") => "in".to_string(),
                            Some("out") => "out".to_string(),
                            _ => "custom".to_string(),
                        },
                    };
                    let u = match t.unit.unwrap_or(TextUnit::Layer) {
                        TextUnit::Layer => "layer",
                        TextUnit::Letters => "letters",
                        TextUnit::Words => "words",
                        TextUnit::Lines => "lines",
                    }
                    .to_string();
                    let disc = t.discrete.as_ref().map(|d| match d {
                        kino_schema::DiscreteSpec::Instant => "instant".to_string(),
                        kino_schema::DiscreteSpec::Blink { .. } => "blink".to_string(),
                    });
                    (
                        unit_spread(layer, t, options.fonts),
                        t.easing.clone(),
                        t.intensity.unwrap_or(50),
                        u,
                        finite(t.stagger.unwrap_or(0.0), 0.0),
                        t.text_clip.unwrap_or(false),
                        t.preset.as_ref().map(|p| p.id.clone()),
                        t.delays.clone(),
                        disc,
                        t.from.keys().cloned().collect::<Vec<_>>(),
                        t.to.keys().cloned().collect::<Vec<_>>(),
                        kind,
                    )
                }
                Animation::Effect(e) => (
                    0.0,
                    e.easing.clone(),
                    e.intensity.unwrap_or(50),
                    "layer".to_string(),
                    0.0,
                    false,
                    None,
                    None,
                    None,
                    e.from
                        .as_ref()
                        .map(|m| m.keys().cloned().collect())
                        .unwrap_or_default(),
                    e.to.keys().cloned().collect(),
                    "effect".to_string(),
                ),
                Animation::Counter(c) => (
                    0.0,
                    c.easing.clone(),
                    c.intensity.unwrap_or(50),
                    "layer".to_string(),
                    0.0,
                    false,
                    None,
                    None,
                    None,
                    Vec::new(),
                    Vec::new(),
                    "counter".to_string(),
                ),
                _ => (
                    0.0,
                    EasingSpec::Named("smooth".to_string()),
                    50,
                    "layer".to_string(),
                    0.0,
                    false,
                    None,
                    None,
                    None,
                    Vec::new(),
                    Vec::new(),
                    anim.kind_str().to_string(),
                ),
            };

            let curve = if length > 0.0 {
                curve_of(&easing_spec, intensity)
            } else {
                CurveInfo::default()
            };
            let made_by = layer
                .move_ref
                .as_ref()
                .map(|m| m.instance.clone())
                .or_else(|| {
                    move_ids
                        .iter()
                        .find(|mid| anim.id().starts_with(&format!("{mid}.")))
                        .map(|s| (*s).to_string())
                });
            let handoff = carry_ids
                .iter()
                .any(|cid| anim.id().starts_with(&format!("{cid}.")));

            let src_anim_id = source_flat
                .as_ref()
                .and_then(|sf| sf.get(pos).map(|e| e.animation.id().to_string()))
                .or_else(|| {
                    if item.source.component_path.is_some() {
                        None
                    } else {
                        Some(anim.id().to_string())
                    }
                });

            let tween_idx = tweens.len();
            tweens.push(ViewTween {
                id: anim.id().to_string(),
                item_id: item.id.clone(),
                name: if anim.name().is_empty() {
                    anim.id().to_string()
                } else {
                    anim.name().to_string()
                },
                keys,
                from_keys,
                to_keys,
                start,
                end: end + spread,
                duration: length,
                kind: kind_str,
                easing: easing_key(&easing_spec),
                intensity,
                overshoots: curve.overshoots,
                linear: curve.linear,
                wobbles: curve.wobbles,
                unit: unit_str,
                spread,
                stagger,
                text_clip,
                preset: preset_id,
                delays,
                discrete: discrete_str,
                counter: matches!(anim, Animation::Counter(_)),
                move_id: made_by,
                handoff,
                source: TweenSource {
                    animation_id: src_anim_id,
                    layer_id: item.source.layer_id.clone(),
                    scene_id: item.source.scene_id.clone(),
                },
            });
            tweens_by_item
                .entry(item.id.clone())
                .or_default()
                .push(tween_idx);
        }
    }

    // Phase 5: Mark in-place motion (particles, stroke trims, path morphs, per-unit text reveals).
    for (z, layer) in ordered_layers.iter().enumerate() {
        let item = &mut items[z];
        let item_tweens: Vec<&ViewTween> = tweens_by_item
            .get(&item.id)
            .map(|idxs| idxs.iter().map(|&i| &tweens[i]).collect())
            .unwrap_or_default();

        // Particle generators
        let has_particles = layer.animations.iter().any(|a| {
            is_animation_enabled(a)
                && matches!(a, Animation::Effect(e) if PARTICLE_EFFECT_KEYS.contains(&e.effect.as_str()))
        });
        if has_particles {
            let mut moving = vec![0u8; count];
            let mut flicker_hz = vec![0.0_f32; count];
            let mut flicker = vec![0.0_f32; count];
            for (idx, &t) in times.iter().enumerate() {
                if item.samples.opacity[idx] < 0.05 {
                    continue;
                }
                if let Ok(active) = effects_at(layer, t) {
                    for ef in active {
                        if PARTICLE_EFFECT_KEYS.contains(&ef.effect.as_str()) {
                            let op = ef
                                .parameters
                                .get("opacity")
                                .and_then(Value::as_f64)
                                .unwrap_or(1.0);
                            if op > 0.0 {
                                moving[idx] = 1;
                                let fl = ef
                                    .parameters
                                    .get("flicker")
                                    .and_then(Value::as_f64)
                                    .unwrap_or(0.0);
                                if fl > 0.0 {
                                    flicker_hz[idx] = flicker_hz[idx].max(6.0);
                                    flicker[idx] = flicker[idx].max((fl * op) as f32);
                                }
                            }
                        }
                    }
                }
            }
            item.samples.moving = Some(moving);
            item.samples.flicker_hz = Some(flicker_hz);
            item.samples.flicker = Some(flicker);
        }

        // Stroke trim animations
        if stroke_weight(layer) > 0.0 {
            let trims: Vec<&ViewTween> = item_tweens
                .iter()
                .copied()
                .filter(|tw| {
                    tw.keys
                        .iter()
                        .any(|k| TRIM_MOTION_KEYS.contains(&k.as_str()))
                })
                .collect();
            if !trims.is_empty() {
                let moving = item.samples.moving.get_or_insert_with(|| vec![0u8; count]);
                for (idx, &t) in times.iter().enumerate() {
                    if item.samples.opacity[idx] >= 0.05
                        && trims.iter().any(|tw| t > tw.start && t < tw.end)
                    {
                        moving[idx] = 1;
                    }
                }
            }
        }

        // Path morphs
        let flat = &per_layer_local[z].0;
        let morphs: Vec<&Animation> = flat
            .iter()
            .map(|e| &e.animation)
            .filter(|a| animation_keys(a).iter().any(|k| k == "path"))
            .collect();
        if !morphs.is_empty() {
            let moving = item.samples.moving.get_or_insert_with(|| vec![0u8; count]);
            for (idx, &t) in times.iter().enumerate() {
                if item.samples.opacity[idx] >= 0.05
                    && morphs.iter().any(|a| {
                        let s = finite(a.start(), 0.0);
                        let d = match a {
                            Animation::In(x) | Animation::Out(x) | Animation::Custom(x) => {
                                finite(x.duration, 0.0)
                            }
                            _ => 0.0,
                        };
                        t > s && (loops(a) || t < s + d)
                    })
                {
                    moving[idx] = 1;
                }
            }
        }

        // Per-unit text reveals
        if layer.layer_type == LayerType::Text {
            let near_op = |t: f64| -> f32 {
                let i = (t * rate)
                    .round()
                    .clamp(0.0, (count.saturating_sub(1)) as f64) as usize;
                item.samples.opacity[i]
            };
            let reveals: Vec<&ViewTween> = item_tweens
                .iter()
                .copied()
                .filter(|tw| {
                    tw.spread > 0.0
                        && tw.unit != "layer"
                        && tw.keys.iter().any(|k| k == "opacity")
                        && near_op(tw.start)
                            .max(near_op(tw.end))
                            .max(near_op(tw.end + 1.0 / rate))
                            >= 0.05
                })
                .collect();
            if !reveals.is_empty() {
                let moving = item.samples.moving.get_or_insert_with(|| vec![0u8; count]);
                for (idx, &t) in times.iter().enumerate() {
                    if reveals.iter().any(|tw| t > tw.start && t < tw.end) {
                        moving[idx] = 1;
                    }
                }
            }
        }
    }

    // Build lookup indexes
    let mut by_id = HashMap::with_capacity(items.len());
    let mut direct_items = HashMap::new();
    for (idx, item) in items.iter().enumerate() {
        by_id.insert(item.id.clone(), idx);
        if !item.source.layer_id.is_empty()
            && item.source.component_path.is_none()
            && item.source.instance_id.is_none()
        {
            direct_items
                .entry(item.source.layer_id.clone())
                .or_insert(idx);
        }
    }
    let layers_by_id: HashMap<String, usize> = source
        .layers
        .iter()
        .enumerate()
        .map(|(i, l)| (l.id.clone(), i))
        .collect();
    let audio_layers: Vec<Layer> = source
        .layers
        .iter()
        .filter(|l| l.layer_type == LayerType::Audio && !l.src.is_empty() && l.visible)
        .cloned()
        .collect();
    let has_audio = expanded.layers.iter().any(|l| {
        l.layer_type == LayerType::Audio
            || (l.layer_type == LayerType::Video && finite(l.volume, 1.0) > 0.0)
    });
    let moves: Vec<ViewMove> = source_moves
        .iter()
        .filter_map(|m| {
            let tags = m.tags.clone()?;
            Some(ViewMove {
                id: m.id.clone(),
                name: m.name.clone(),
                tags,
                settings: m.settings.clone(),
                start: finite(m.start.unwrap_or(0.0), 0.0),
                end: finite(m.end.unwrap_or(duration), duration),
                trigger: m.trigger.clone(),
            })
        })
        .collect();

    Ok(CheckView {
        width: finite(expanded.width, 1920.0),
        height: finite(expanded.height, 1080.0),
        duration,
        fps: rate,
        times,
        scene_id: scene_id.to_string(),
        scene_name: if source.name.is_empty() {
            scene_id.to_string()
        } else {
            source.name.clone()
        },
        scene: source.clone(),
        cues: document.cues.clone().unwrap_or_default(),
        clip_links: document.clip_links.clone().unwrap_or_default(),
        sources: document.sources.clone(),
        audio_layers,
        program_inputs: crate::programs::inputs_of(source),
        program_texts: crate::programs::printed_texts(source),
        program_prints: crate::programs::program_prints(source),
        video_type: document.video_type,
        rhythm: document.rhythm.clone(),
        background: if expanded.background_enabled {
            Some(expanded.background.clone())
        } else {
            None
        },
        audio: has_audio,
        items,
        tweens,
        effects,
        behaviors,
        retimes,
        assertions: source.assertions.clone().unwrap_or_default(),
        rests: source.rests.clone().unwrap_or_default(),
        moves,
        programs: None,
        by_id,
        direct_items,
        layers_by_id,
        tweens_by_item,
    })
}

fn amount_xy_max(spec: &kino_schema::AmountSpec) -> f64 {
    match spec {
        kino_schema::AmountSpec::Scalar(v) => v.abs(),
        kino_schema::AmountSpec::PerKey(map) => {
            let x = map.get("x").copied().unwrap_or(0.0).abs();
            let y = map.get("y").copied().unwrap_or(0.0).abs();
            x.max(y)
        }
    }
}

// ---------------------------------------------------------------- Geometry & query helpers

#[inline]
pub fn area(rect: Rect) -> f64 {
    rect.area()
}

#[inline]
pub fn intersection(a: Rect, b: Rect) -> Rect {
    Rect::new(
        a.x0.max(b.x0),
        a.y0.max(b.y0),
        a.x1.min(b.x1),
        a.y1.min(b.y1),
    )
}

#[inline]
pub fn overlap_area(a: Rect, b: Rect) -> f64 {
    intersection(a, b).area()
}

#[inline]
pub fn round_box(rect: Rect) -> [i32; 4] {
    rect.round_box()
}

/// Groups contiguous sample indices where `test(index)` is true into `SampleRun`s.
pub fn runs<F: FnMut(usize) -> bool>(count: usize, mut test: F) -> Vec<SampleRun> {
    let mut found = Vec::new();
    let mut from: Option<usize> = None;
    for idx in 0..=count {
        let on = idx < count && test(idx);
        if on && from.is_none() {
            from = Some(idx);
        } else if !on && let Some(start) = from.take() {
            found.push(SampleRun {
                from: start,
                to: idx - 1,
                length: idx - start,
            });
        }
    }
    found
}

pub fn longest_run(list: &[SampleRun]) -> Option<SampleRun> {
    list.iter().copied().max_by_key(|r| r.length)
}

pub fn box_at(item: &ViewItem, index: usize) -> Rect {
    Rect::new(
        item.samples.x0[index] as f64,
        item.samples.y0[index] as f64,
        item.samples.x1[index] as f64,
        item.samples.y1[index] as f64,
    )
}

pub fn fill_colors_at(item: &ViewItem, index: usize) -> Vec<String> {
    if let Some(c) = &item.samples.colors {
        c.get(index).cloned().unwrap_or_default()
    } else {
        paint_colors(item.fill.as_ref())
    }
}

pub fn is_text(item: &ViewItem) -> bool {
    item.kind == "text" && item.text.as_deref().is_some_and(|s| !s.trim().is_empty())
}

pub fn is_decor(item: &ViewItem) -> bool {
    matches!(item.role.as_deref(), Some("decor" | "background"))
}

pub fn max_opacity(item: &ViewItem) -> f64 {
    item.samples.opacity.iter().copied().fold(0.0_f32, f32::max) as f64
}

pub fn never_shown(item: &ViewItem) -> bool {
    !item.is_mask && max_opacity(item) < 0.01
}

pub fn at_full_opacity(item: &ViewItem, index: usize) -> bool {
    (item.samples.opacity[index] as f64) >= (0.9 * max_opacity(item)).max(0.3)
}

pub fn max_scale(item: &ViewItem) -> f64 {
    held_max(&item.samples.scale, &item.samples.opacity)
}

fn held_max(scale: &[f32], opacity: &[f32]) -> f64 {
    let mut held = 0.0_f64;
    let mut peak = 0.0_f64;
    for i in 0..scale.len() {
        if opacity[i] <= 0.05 {
            continue;
        }
        let s = scale[i] as f64;
        peak = peak.max(s);
        if i < 2 || opacity[i - 1] <= 0.05 || opacity[i - 2] <= 0.05 {
            continue;
        }
        let steady = (s - scale[i - 1] as f64).abs() <= 0.01 * s
            && (scale[i - 1] as f64 - scale[i - 2] as f64).abs() <= 0.01 * s;
        if steady {
            held = held.max(s);
        }
    }
    if held > 0.0 {
        held
    } else if peak > 0.0 {
        peak
    } else {
        1.0
    }
}

pub fn is_move_tween(tween: &ViewTween) -> bool {
    tween.keys.iter().any(|k| MOVE_KEYS.contains(&k.as_str()))
}

pub fn words_of(text: &str) -> Vec<&str> {
    text.split_whitespace().collect()
}

pub fn characters_of(text: &str) -> usize {
    let collapsed: Vec<&str> = text.split_whitespace().collect();
    if collapsed.is_empty() {
        0
    } else {
        collapsed.iter().map(|w| w.chars().count()).sum::<usize>() + collapsed.len() - 1
    }
}

pub fn has_key_number(text: &str) -> bool {
    let bytes = text.as_bytes();
    for (i, &b) in bytes.iter().enumerate() {
        if b.is_ascii_digit() {
            // Currency or percent or multiplier nearby, or 3+ digit/sep token
            if i > 0 && matches!(bytes[i - 1], b'$' | b'%') {
                return true;
            }
            if i + 1 < bytes.len()
                && matches!(
                    bytes[i + 1],
                    b'%' | b'$' | b'x' | b'X' | b'k' | b'K' | b'm' | b'M'
                )
            {
                return true;
            }
            let mut run = 0usize;
            for &c in &bytes[i..] {
                if c.is_ascii_digit() || matches!(c, b'.' | b',' | b':' | b'/' | b'-') {
                    run += 1;
                } else {
                    break;
                }
            }
            if run >= 3 {
                return true;
            }
        }
    }
    false
}

/// Clearcast recommended hold time for a text string, in seconds.
pub fn recommended_hold(text: &str) -> f64 {
    let words = words_of(text).len() as f64;
    0.2 * words
        + if words <= 9.0 { 2.0 } else { 3.0 }
        + if has_key_number(text) { 2.0 } else { 0.0 }
}

pub fn is_link_text(item: &ViewItem) -> bool {
    let s = item.text.as_deref().unwrap_or("").trim();
    if s.is_empty() || s.contains(' ') {
        return false;
    }
    if s.starts_with("http://")
        || s.starts_with("https://")
        || s.starts_with("www.")
        || s.starts_with('@')
    {
        return true;
    }
    let lower = s.to_ascii_lowercase();
    for tld in [
        ".com", ".dev", ".ai", ".io", ".app", ".co", ".org", ".net", ".so", ".sh", ".gg", ".xyz",
    ] {
        if lower.contains(tld) {
            return true;
        }
    }
    false
}

/// A layer in a place slower than this (frame widths a second) stands still in the picture.
const CAMERA_AT_REST: f64 = 0.05;
/// The fastest a word may cross the picture and be read by an eye that goes along with it, in frame
/// widths a second: about 30 degrees a second on a screen 40 degrees wide.
const EYE_FOLLOWS: f64 = 0.75;

impl CheckView {
    #[inline]
    pub fn frame_rect(&self) -> Rect {
        Rect::new(0.0, 0.0, self.width, self.height)
    }

    #[inline]
    pub fn frame_area(&self) -> f64 {
        (self.width * self.height).max(1.0)
    }

    #[inline]
    pub fn scale_of(&self) -> f64 {
        self.width.min(self.height) / 1080.0
    }

    #[inline]
    pub fn is_portrait(&self) -> bool {
        self.height / self.width.max(1.0) >= 1.5
    }

    #[inline]
    pub fn frame_at(&self, t: f64) -> usize {
        if self.times.is_empty() {
            return 0;
        }
        (t * self.fps)
            .round()
            .clamp(0.0, (self.times.len() - 1) as f64) as usize
    }

    /// The last sample a frame of the film shows. The scene's end is one frame past it.
    pub fn last_shown(&self, output_fps: f64) -> usize {
        let fps = output_fps.max(1.0);
        let last = ((self.duration * fps).round() - 1.0).max(0.0) / fps;
        ((last * self.fps + 1e-6).floor() as usize).min(self.times.len().saturating_sub(1))
    }

    pub fn item_by_id(&self, id: &str) -> Option<&ViewItem> {
        self.by_id.get(id).map(|&idx| &self.items[idx])
    }

    pub fn direct_item_of(&self, layer_id: &str, allow_component: bool) -> Option<&ViewItem> {
        if let Some(&idx) = self.direct_items.get(layer_id) {
            return Some(&self.items[idx]);
        }
        if allow_component {
            self.item_by_id(layer_id)
        } else {
            None
        }
    }

    pub fn layer_of(&self, item_or_id: &str) -> Option<&Layer> {
        if let Some(&idx) = self.layers_by_id.get(item_or_id) {
            return Some(&self.scene.layers[idx]);
        }
        if let Some(item) = self.item_by_id(item_or_id)
            && let Some(&idx) = self.layers_by_id.get(&item.source.layer_id)
        {
            return Some(&self.scene.layers[idx]);
        }
        None
    }

    pub fn tweens_of(&self, item_id: &str) -> Vec<&ViewTween> {
        self.tweens_by_item
            .get(item_id)
            .map(|idxs| idxs.iter().map(|&i| &self.tweens[i]).collect())
            .unwrap_or_default()
    }

    pub fn chain_of<'a>(&'a self, item: &'a ViewItem) -> Vec<&'a ViewItem> {
        let mut chain = vec![item];
        let mut cur = item
            .parent_id
            .as_deref()
            .and_then(|pid| self.item_by_id(pid));
        while let Some(p) = cur {
            if chain.len() >= 64 {
                break;
            }
            chain.push(p);
            cur = p.parent_id.as_deref().and_then(|pid| self.item_by_id(pid));
        }
        chain
    }

    pub fn visible_box_at(&self, item: &ViewItem, index: usize) -> Rect {
        let mut rect = box_at(item, index);
        for cid in &item.clip_ids {
            if let Some(clip) = self.item_by_id(cid)
                && !clip.mask_invert
            {
                rect = intersection(rect, box_at(clip, index));
            }
        }
        if let Some(mid) = &item.mask_id
            && let Some(clip) = self.item_by_id(mid)
            && !clip.mask_invert
        {
            rect = intersection(rect, box_at(clip, index));
        }
        rect
    }

    pub fn inside_share(&self, rect: Rect) -> f64 {
        let whole = rect.area();
        if whole <= 0.0 {
            return 0.0;
        }
        overlap_area(rect, self.frame_rect()) / whole
    }

    pub fn frame_share(&self, rect: Rect) -> f64 {
        overlap_area(rect, self.frame_rect()) / self.frame_area()
    }

    pub fn shown_share(&self, item: &ViewItem, index: usize) -> f64 {
        let rect = box_at(item, index);
        let whole = rect.area();
        if whole <= 0.0 {
            return 0.0;
        }
        let mut clipped = intersection(rect, self.frame_rect());
        for cid in &item.clip_ids {
            if let Some(clip) = self.item_by_id(cid) {
                clipped = intersection(clipped, box_at(clip, index));
            }
        }
        clipped.area() / whole
    }

    pub fn speed_at(&self, item: &ViewItem, index: usize) -> f64 {
        if self.times.len() < 2 {
            return 0.0;
        }
        let last = self.times.len() - 1;
        let a = index.saturating_sub(1);
        let b = (index + 1).min(last);
        if a == b {
            return 0.0;
        }
        let s = &item.samples;
        let dx = ((s.x0[b] + s.x1[b]) - (s.x0[a] + s.x1[a])) as f64 * 0.5;
        let dy = ((s.y0[b] + s.y1[b]) - (s.y0[a] + s.y1[a])) as f64 * 0.5;
        (dx.hypot(dy) * self.fps) / (b - a) as f64 / self.width.max(1.0)
    }

    pub fn move_started_at(&self, item: &ViewItem, index: usize) -> Option<f64> {
        let time = self.times[index];
        let mut started: Option<f64> = None;
        for entry in self.chain_of(item) {
            for tw in self.tweens_of(&entry.id) {
                if tw.kind != "out"
                    && tw.keys.iter().any(|k| PLACE_KEYS.contains(&k.as_str()))
                    && tw.start <= time + 1.0 / self.fps
                    && tw.end > time
                    && started.is_none_or(|s| tw.start < s)
                {
                    started = Some(tw.start);
                }
            }
        }
        started
    }

    pub fn starts_with_cut(&self, item: &ViewItem, index: usize) -> bool {
        let hidden = if index == 0 {
            item.samples.opacity[0] > 0.05
        } else {
            item.samples.opacity[index - 1] <= 0.05
        };
        let Some(started) = self.move_started_at(item, index) else {
            return false;
        };
        hidden && started >= self.times[index] - 2.0 / self.fps - 1e-6
    }

    pub fn moving_at(&self, item: &ViewItem, t: f64, keys: Option<&[&str]>) -> bool {
        for entry in self.chain_of(item) {
            for tw in self.tweens_of(&entry.id) {
                if t > tw.start + 1e-6
                    && t < tw.end - 1e-6
                    && keys.is_none_or(|ks| tw.keys.iter().any(|k| ks.contains(&k.as_str())))
                {
                    return true;
                }
            }
        }
        false
    }

    pub fn tints_at(&self, index: usize) -> Vec<&ViewItem> {
        let frame_a = self.frame_area();
        let videos: Vec<&ViewItem> = self
            .items
            .iter()
            .filter(|i| i.kind == "video" && i.samples.opacity[index] > 0.5)
            .collect();
        if videos.is_empty() {
            return Vec::new();
        }
        self.items
            .iter()
            .filter(|item| {
                if matches!(item.kind.as_str(), "video" | "image" | "text")
                    || item.is_mask
                    || !item.painted
                {
                    return false;
                }
                let alpha = item.samples.opacity[index] as f64 * item.paint_alpha.unwrap_or(1.0);
                if alpha < DIMMED {
                    return false;
                }
                if overlap_area(self.visible_box_at(item, index), self.frame_rect())
                    < FULL_FRAME * frame_a
                {
                    return false;
                }
                videos.iter().any(|v| v.z < item.z)
            })
            .collect()
    }

    pub fn dimmed_at(&self, index: usize) -> bool {
        !self.tints_at(index).is_empty()
    }

    pub fn in_rest(&self, time: f64) -> bool {
        let mut sorted = self.rests.clone();
        sorted.sort_by(|a, b| a.at.total_cmp(&b.at));
        let mut left = REST_MOST;
        for rest in sorted {
            if left <= 1e-6 {
                break;
            }
            let until = rest.until.min(rest.at + left);
            if time >= rest.at - 1e-6 && time <= until + 1e-6 {
                return true;
            }
            left -= (until - rest.at).max(0.0);
        }
        false
    }

    pub fn type_limits(&self) -> (f64, f64, &'static str) {
        let s = self.scale_of();
        if self.is_portrait() {
            (32.0 * s, 90.0 * s, "9:16")
        } else {
            (36.0 * s, 64.0 * s, "16:9")
        }
    }

    pub fn readable_floor(&self) -> (f64, f64) {
        let side = self.width.min(self.height);
        (0.03 * side, 0.04 * side)
    }

    pub fn steady_scale_at(&self, item: &ViewItem, index: usize) -> bool {
        let Some(fs) = item.font_size else {
            return false;
        };
        let sc = &item.samples.scale;
        let cur = sc[index] as f64;
        if cur <= 0.0 {
            return false;
        }
        let a = index.saturating_sub(1);
        let b = (index + 1).min(self.times.len().saturating_sub(1));
        if a != b && ((sc[b] as f64 - sc[a] as f64).abs() * self.fps) / (b - a) as f64 > 0.05 * cur
        {
            return false;
        }
        let drawn = fs * cur;
        let (body, _, _) = self.type_limits();
        if drawn >= body {
            return true;
        }
        let parent = item
            .parent_id
            .as_deref()
            .and_then(|pid| self.item_by_id(pid));
        let own_at = |i: usize| -> f32 {
            let v = sc[i];
            if let Some(p) = parent {
                if p.samples.scale[i] > 0.0 {
                    v / p.samples.scale[i]
                } else {
                    v
                }
            } else {
                v
            }
        };
        let own_vec: Vec<f32> = (0..sc.len()).map(own_at).collect();
        let max_own = held_max(&own_vec, &item.samples.opacity);
        drawn >= body * 0.5 && own_vec[index] as f64 >= 0.9 * max_own
    }

    /// Whether a layer that stands still in a place goes by because the camera does: how fast its
    /// fastest edge crosses the picture then, in frame widths a second.
    pub fn passing_at(&self, item: &ViewItem, index: usize) -> Option<f64> {
        if !item.in_room || self.moving_at(item, self.times[index], None) {
            return None;
        }
        let shown = |i: &usize| item.samples.opacity[*i] > 0.05;
        let a = Some(index.saturating_sub(1)).filter(shown).unwrap_or(index);
        let b = Some(index + 1).filter(|b| *b < self.times.len() && shown(b));
        let b = b.unwrap_or(index);
        if a == b {
            return None;
        }
        let (from, to) = (box_at(item, a), box_at(item, b));
        let edges = [
            to.x0 - from.x0,
            to.x1 - from.x1,
            to.y0 - from.y0,
            to.y1 - from.y1,
        ];
        let most = edges
            .into_iter()
            .fold(0.0, |most: f64, by| most.max(by.abs()));
        let speed = most / (self.times[b] - self.times[a]) / self.width.max(1.0);
        (speed > CAMERA_AT_REST).then_some(speed)
    }

    /// [`CheckView::readable_at`], or on a wall the camera goes by: such words grow and slide with
    /// the wall, and the eye goes along.
    pub fn read_at(&self, item: &ViewItem, index: usize) -> bool {
        let Some(speed) = self.passing_at(item, index) else {
            return self.readable_at(item, index);
        };
        at_full_opacity(item, index)
            && item.samples.blur[index] <= 2.0
            && speed <= EYE_FOLLOWS
            && self.shown_share(item, index) >= 0.9
    }

    pub fn readable_at(&self, item: &ViewItem, index: usize) -> bool {
        at_full_opacity(item, index)
            && item.samples.blur[index] <= 2.0
            && (item.samples.scale[index] as f64 >= 0.9 * max_scale(item)
                || self.steady_scale_at(item, index))
            && self.speed_at(item, index) <= 0.15
            && self.shown_share(item, index) >= 0.9
    }

    pub fn readable_runs(&self, item: &ViewItem, text_index: Option<i16>) -> Vec<SampleRun> {
        self.runs_of(item, text_index, Self::readable_at)
    }

    /// The stretches [`CheckView::read_at`] holds for.
    pub fn read_runs(&self, item: &ViewItem, text_index: Option<i16>) -> Vec<SampleRun> {
        self.runs_of(item, text_index, Self::read_at)
    }

    fn runs_of(
        &self,
        item: &ViewItem,
        text_index: Option<i16>,
        holds: fn(&Self, &ViewItem, usize) -> bool,
    ) -> Vec<SampleRun> {
        runs(self.times.len(), |i| {
            let ti_ok = match (text_index, &item.samples.text_index) {
                (Some(want), Some(arr)) => arr[i] == want,
                _ => true,
            };
            ti_ok && holds(self, item, i)
        })
    }

    pub fn reading_texts(&self) -> Vec<&ViewItem> {
        self.items
            .iter()
            .filter(|i| is_text(i) && !is_decor(i) && !i.is_mask && max_opacity(i) >= 0.3)
            .collect()
    }

    pub fn drawn_size(&self, item: &ViewItem) -> f64 {
        let runs_list = self.readable_runs(item, None);
        let mut best_scale = 0.0_f64;
        for r in runs_list {
            for &sc in &item.samples.scale[r.from..=r.to] {
                best_scale = best_scale.max(sc as f64);
            }
        }
        let scale = if best_scale > 0.0 {
            best_scale
        } else {
            max_scale(item)
        };
        item.font_size.unwrap_or(0.0) * scale
    }

    pub fn headlines(&self) -> Vec<&ViewItem> {
        let texts = self.reading_texts();
        let marked: Vec<&ViewItem> = texts
            .iter()
            .copied()
            .filter(|i| i.role.as_deref() == Some("headline"))
            .collect();
        if !marked.is_empty() {
            return marked;
        }
        let candidates: Vec<&ViewItem> = texts
            .into_iter()
            .filter(|i| {
                !matches!(
                    i.role.as_deref(),
                    Some("logo" | "caption" | "cta" | "body" | "subhead" | "label" | "ui")
                ) && !i.counter
                    && !is_link_text(i)
            })
            .collect();
        candidates
            .into_iter()
            .max_by(|a, b| self.drawn_size(a).total_cmp(&self.drawn_size(b)))
            .into_iter()
            .collect()
    }

    pub fn covers_frame(&self, item: &ViewItem) -> bool {
        let frame_a = self.frame_area();
        let mut best = 0.0_f64;
        for idx in 0..self.times.len() {
            if item.samples.opacity[idx] <= 0.05 {
                continue;
            }
            let rect = self.visible_box_at(item, idx);
            let s = self.inside_share(rect) * rect.area() / frame_a;
            if s > best {
                best = s;
            }
        }
        best >= 0.95
    }

    pub fn primary_items(&self) -> Vec<&ViewItem> {
        self.items
            .iter()
            .filter(|item| {
                !item.is_mask
                    && !is_decor(item)
                    && !item.perpetual
                    && (is_text(item)
                        || matches!(item.role.as_deref(), Some("logo" | "hero" | "cta"))
                        || matches!(item.kind.as_str(), "image" | "video"))
                    && max_opacity(item) >= 0.3
                    && !self.covers_frame(item)
            })
            .collect()
    }

    pub fn speech_timed(&self) -> HashSet<String> {
        let mut ids = HashSet::new();
        let mut roots = HashSet::new();
        for item in &self.items {
            if item.role.as_deref() != Some("caption") {
                continue;
            }
            let Some(page) = item
                .parent_id
                .as_deref()
                .and_then(|pid| self.item_by_id(pid))
            else {
                continue;
            };
            if page.kind != "group" {
                continue;
            }
            let Some(root) = page
                .parent_id
                .as_deref()
                .and_then(|pid| self.item_by_id(pid))
            else {
                continue;
            };
            if root.kind != "group" {
                continue;
            }
            roots.insert(root.id.clone());
            let mut cur = Some(item);
            while let Some(c) = cur {
                if !ids.insert(c.id.clone()) {
                    break;
                }
                cur = c.parent_id.as_deref().and_then(|pid| self.item_by_id(pid));
            }
        }
        for item in &self.items {
            if item.kind == "text"
                && item
                    .parent_id
                    .as_ref()
                    .is_some_and(|pid| roots.contains(pid))
            {
                ids.insert(item.id.clone());
            }
        }
        ids
    }

    pub fn designed_texts(&self) -> Vec<&ViewItem> {
        let timed = self.speech_timed();
        self.reading_texts()
            .into_iter()
            .filter(|i| !timed.contains(&i.id))
            .collect()
    }

    fn shown_set(
        &self,
        primary: &[&ViewItem],
        timed: &HashSet<String>,
        index: usize,
    ) -> HashSet<usize> {
        let mut set = HashSet::new();
        for item in primary {
            if item.samples.opacity[index] >= 0.5 && !timed.contains(&item.id) {
                set.insert(item.z);
            }
        }
        set
    }

    pub fn cuts(&self) -> Vec<f64> {
        if self.times.is_empty() {
            return vec![0.0];
        }
        let primary = self.primary_items();
        let timed = self.speech_timed();
        let mut found = vec![0usize];
        let mut previous = self.shown_set(&primary, &timed, 0);
        for idx in 1..self.times.len() {
            let current = self.shown_set(&primary, &timed, idx);
            if !previous.is_empty() {
                let prev_len = previous.len() as f64;
                let kept = previous.iter().filter(|id| current.contains(id)).count() as f64;
                let gone = previous.iter().filter(|id| !current.contains(id)).count() as f64;
                let sudden = previous
                    .iter()
                    .filter(|&&z| {
                        !current.contains(&z) && self.items[z].samples.opacity[idx] < 0.05
                    })
                    .count() as f64;
                let last_t = self.times[*found.last().unwrap()];
                if gone / prev_len >= 0.6
                    && sudden / prev_len >= 0.6
                    && kept / prev_len <= 0.4
                    && self.times[idx] - last_t >= 0.5
                {
                    found.push(idx);
                }
            }
            previous = current;
        }
        let mut cuts = found.into_iter().map(|i| self.times[i]).collect();
        with_drawn(self, &mut cuts, 0.5);
        cuts
    }

    pub fn sections(&self) -> Vec<SceneSection> {
        let primary = self.primary_items();
        let timed = self.speech_timed();
        let step = (0.5 * self.fps).round().max(1.0) as usize;
        let mut starts = vec![0.0_f64];
        for idx in step..self.times.len() {
            let now = self.shown_set(&primary, &timed, idx);
            let before = self.shown_set(&primary, &timed, idx - step);
            if now.is_empty() || before.is_empty() {
                continue;
            }
            if now.iter().any(|id| before.contains(id)) {
                continue;
            }
            let mut first = idx;
            for back in (idx - step + 1)..idx {
                let shown = self.shown_set(&primary, &timed, back);
                if now.iter().any(|id| shown.contains(id)) {
                    first = back;
                    break;
                }
            }
            let t = self.times[first];
            if t - *starts.last().unwrap() >= 1.0 {
                starts.push(t);
            }
        }
        with_drawn(self, &mut starts, 1.0);
        starts
            .iter()
            .enumerate()
            .map(|(i, &start)| SceneSection {
                start,
                end: starts.get(i + 1).copied().unwrap_or(self.duration),
            })
            .collect()
    }

    pub fn in_mask(&self, item: &ViewItem) -> bool {
        self.chain_of(item).iter().any(|e| e.is_mask)
    }

    pub fn is_helper_layer(&self, item: &ViewItem) -> bool {
        if self.in_mask(item) {
            return true;
        }
        self.items
            .iter()
            .any(|other| other.cutout_of.as_deref() == Some(item.id.as_str()))
            || self.only_feeds_a_program(item)
    }

    /// A program on a layer that fills the frame above this one paints with its picture, so what is
    /// seen is the program's, not this layer.
    fn only_feeds_a_program(&self, item: &ViewItem) -> bool {
        self.program_inputs.iter().any(|(reader, read)| {
            *read == item.id
                && self.items.iter().any(|other| {
                    other.id == *reader && other.z > item.z && self.covers_frame(other)
                })
        })
    }

    pub fn is_perpetual(&self, item: &ViewItem) -> bool {
        self.chain_of(item).iter().any(|e| e.perpetual || e.loops)
    }

    pub fn motions(&self) -> Vec<MotionGroup> {
        let mut found: Vec<MotionGroup> = Vec::new();
        for item in &self.items {
            if item.is_mask || never_shown(item) {
                continue;
            }
            let mut idxs: Vec<usize> = self
                .tweens_by_item
                .get(&item.id)
                .cloned()
                .unwrap_or_default()
                .into_iter()
                .filter(|&i| {
                    let tw = &self.tweens[i];
                    tw.duration > 0.0 && !tw.counter && !tw.keys.iter().any(|k| k == "visible")
                })
                .collect();
            idxs.sort_by(|&a, &b| self.tweens[a].start.total_cmp(&self.tweens[b].start));

            for tw_idx in idxs {
                let tw = &self.tweens[tw_idx];
                if let Some(m) = found.iter_mut().find(|m| {
                    m.item_id == item.id && (m.start - tw.start).abs() <= 1.0 / self.fps + 1e-6
                }) {
                    let had_move = m
                        .tween_indices
                        .iter()
                        .any(|&i| is_move_tween(&self.tweens[i]));
                    m.tween_indices.push(tw_idx);
                    m.duration = m.duration.max(tw.duration);
                    m.end = m.end.max(tw.end);
                    if is_move_tween(tw) && !had_move {
                        m.easing = tw.easing.clone();
                        m.intensity = tw.intensity;
                    }
                    if tw.kind != "custom" {
                        m.kind = tw.kind.clone();
                    }
                } else {
                    found.push(MotionGroup {
                        item_id: item.id.clone(),
                        start: tw.start,
                        end: tw.end,
                        duration: tw.duration,
                        easing: tw.easing.clone(),
                        intensity: tw.intensity,
                        kind: tw.kind.clone(),
                        tween_indices: vec![tw_idx],
                    });
                }
            }
        }
        found
    }

    pub fn entrances(&self) -> Vec<MotionGroup> {
        let mut first: HashMap<String, MotionGroup> = HashMap::new();
        for m in self.motions() {
            if m.kind != "in" {
                continue;
            }
            match first.get(&m.item_id) {
                Some(cur) if cur.start <= m.start => {}
                _ => {
                    first.insert(m.item_id.clone(), m);
                }
            }
        }
        first.into_values().collect()
    }

    pub fn first_entrances(&self) -> Vec<(f64, MotionGroup, f64)> {
        let mut list = self.entrances();
        list.sort_by(|a, b| a.start.total_cmp(&b.start));
        let cut_times = self.cuts();
        let mut out = Vec::new();
        for (pos, &cut) in cut_times.iter().enumerate() {
            let next_cut = cut_times.get(pos + 1).copied().unwrap_or(f64::INFINITY);
            if let Some(m) = list
                .iter()
                .find(|e| e.start >= cut - 1e-6 && e.start < next_cut)
            {
                out.push((cut, m.clone(), m.start - cut));
            }
        }
        out
    }

    pub fn good_entrance_delay(&self, delay: f64) -> bool {
        delay >= 0.1 - 0.5 / self.fps && delay <= 0.3 + 0.5 / self.fps
    }

    pub fn cues_of(&self, kind: &str) -> Vec<&Cue> {
        self.cues
            .iter()
            .filter(|c| match kind {
                "marker" => c.kind == CueKind::Marker,
                "beat" => matches!(c.kind, CueKind::Beat | CueKind::Onset),
                "trigger" => matches!(
                    c.kind,
                    CueKind::Marker | CueKind::Accent | CueKind::Onset | CueKind::Beat
                ),
                _ => true,
            })
            .collect()
    }
}
