//! Supporting operation helpers for project settings, scene length, behavior links, color
//! filters, text fit/style/outlining, shape conversion, script layers, cutout timing, move
//! leftovers, poses, doodles, and footage layout.

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_anim::{
    EvalContext, MAX_TRACK_VALUES, animation_tree_entries, effect_defaults, evaluate_layer,
    is_animation_compatible, media_frame_state, media_playback_range, media_scene_time,
    media_sound_time, ordered_visibility_operations,
};
use kino_geom::shapes::{
    EllipseSpec, ParametricShape, RectangleSpec, StarSpec, can_convert_to_shape,
    convert_to_shape_path,
};
use kino_geom::{
    Contour, CubicSegment, contrast_ratio, cover_box as geom_cover_box, interpolate_path,
    parse_path, safe_area, serialize_path,
};
use kino_schema::{
    Animation, AnimationKey, BehaviorSpec, CheckWaiver, Document, EasingSpec, FrameRate,
    LETTERBOX_MAX, LETTERBOX_MIN, Layer, LayerType, LoopBehavior, LoopMode, MAX_WAIVERS, Paint,
    PathBounds, PlaybackWindow, Rhythm, Scene, SceneFinish, TextAlign, TextCase, TextRangeStyle,
    TextResize, TextStyleRange, TimedAnimation, VerticalAlign, VideoType, create_layer_with_id,
};
use kino_text::{
    FontRegistry, FontSpec, TextLayoutInput, TextStyleOverrides, TextStyleRange as TextRangeKt,
    TextUnitMode, apply_text_style_range, layout_text, outline_glyphs, text_units,
};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::OpsError;
use crate::animations::fresh_animation_ids;
use crate::merge::same_json_value;

/// Default cubic-bezier easing for a doodle's hand-drawn stroke.
pub const HAND_DRAWN_EASING: [f64; 4] = [0.22, 0.08, 0.85, 0.92];

fn round3(value: f64) -> f64 {
    let v = (value * 1000.0).round() / 1000.0;
    if v == 0.0 { 0.0 } else { v }
}

fn round4(value: f64) -> f64 {
    let v = (value * 10000.0).round() / 10000.0;
    if v == 0.0 { 0.0 } else { v }
}

// ---------------------------------------------------------------------------
// Generic Layer JSON patch helper
// ---------------------------------------------------------------------------

/// Merge a JSON `Map<String, Value>` into a `Layer`, preserving `id` and `type`.
pub fn apply_json_patch_to_layer(
    layer: &Layer,
    patch: &Map<String, Value>,
) -> Result<Layer, OpsError> {
    let mut val = serde_json::to_value(layer).map_err(|e| OpsError::Operation(e.to_string()))?;
    if let Some(obj) = val.as_object_mut() {
        for (k, v) in patch {
            if k == "id" || k == "type" {
                continue;
            }
            if v.is_null() {
                // Keep nullable fields like parentId/cornerRadii/shadow as null; remove optional ones.
                if matches!(k.as_str(), "parentId" | "cornerRadii" | "shadow") {
                    obj.insert(k.clone(), Value::Null);
                } else {
                    obj.remove(k);
                }
            } else {
                obj.insert(k.clone(), v.clone());
            }
        }
    }
    let mut updated: Layer = serde_json::from_value(val)
        .map_err(|e| OpsError::Operation(format!("Invalid layer property value: {e}")))?;
    updated.id = layer.id.clone();
    updated.layer_type = layer.layer_type;
    Ok(updated)
}

// ---------------------------------------------------------------------------
// Text layout bridge, fitNewText, patchTextLayer, style_text_range, outline_text
// ---------------------------------------------------------------------------

/// What the text engine needs to lay out a text layer.
pub fn schema_to_text_input(layer: &Layer) -> TextLayoutInput {
    let font_style = match layer.font_style {
        kino_schema::FontStyle::Normal => kino_text::FontStyle::Normal,
        kino_schema::FontStyle::Italic => kino_text::FontStyle::Italic,
    };
    let text_align = match layer.text_align {
        TextAlign::Left => kino_text::TextAlign::Left,
        TextAlign::Center => kino_text::TextAlign::Center,
        TextAlign::Right => kino_text::TextAlign::Right,
    };
    let vertical_align = match layer.vertical_align {
        VerticalAlign::Top => kino_text::VerticalAlign::Top,
        VerticalAlign::Middle => kino_text::VerticalAlign::Middle,
        VerticalAlign::Bottom => kino_text::VerticalAlign::Bottom,
    };
    let text_resize = match layer.text_resize {
        TextResize::Fixed => kino_text::TextResize::Fixed,
        TextResize::Height => kino_text::TextResize::Height,
        TextResize::WidthHeight => kino_text::TextResize::WidthHeight,
    };
    let text_case = match layer.text_case {
        TextCase::Normal => kino_text::TextCase::None,
        TextCase::Upper => kino_text::TextCase::Upper,
        TextCase::Lower => kino_text::TextCase::Lower,
    };
    let ranges: Vec<TextRangeKt> = layer
        .text_style_ranges
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|r| TextRangeKt {
            start: r.start,
            end: r.end,
            style: TextStyleOverrides {
                font_family: r.style.font_family.clone(),
                font_source: r.style.font_source.clone(),
                font_weight: r.style.font_weight,
                font_style: r.style.font_style.map(|s| match s {
                    kino_schema::FontStyle::Normal => kino_text::FontStyle::Normal,
                    kino_schema::FontStyle::Italic => kino_text::FontStyle::Italic,
                }),
                font_size: r.style.font_size,
                fill: r.style.fill.as_ref().and_then(|p| match p {
                    Paint::Solid(s) => Some(s.clone()),
                    _ => None,
                }),
                letter_spacing: r.style.letter_spacing,
                rotation: r.style.rotation,
                baseline_shift: r.style.baseline_shift,
                scale_x: r.style.scale_x,
                scale_y: r.style.scale_y,
            },
        })
        .collect();

    TextLayoutInput {
        text: layer.text.clone(),
        font: FontSpec {
            family: layer.font_family.clone(),
            weight: layer.font_weight,
            style: font_style,
            source: if layer.font_source.is_empty() {
                None
            } else {
                Some(layer.font_source.clone())
            },
            axes: layer.axes.clone().unwrap_or_default(),
            animated_axes: false,
        },
        font_size: layer.font_size,
        width: layer.width,
        height: layer.height,
        letter_spacing: layer.letter_spacing,
        line_height: Some(layer.line_height),
        text_align,
        vertical_align,
        text_resize,
        text_case,
        kerning: layer.kerning,
        ligatures: layer.ligatures,
        tabular_numbers: layer.tabular_numbers.unwrap_or(false),
        fill: match &layer.fill {
            Paint::Solid(s) => Some(s.clone()),
            _ => None,
        },
        text_style_ranges: ranges,
        jitter: None,
    }
}

/// Resize an auto-sized text layer using `kino_text::layout_text` when `fonts` is available.
pub fn resize_text_layer_schema(layer: &Layer, fonts: Option<&FontRegistry>) -> Layer {
    if layer.layer_type != LayerType::Text || layer.text_resize == TextResize::Fixed {
        return layer.clone();
    }
    let Some(reg) = fonts else {
        return layer.clone();
    };
    let input = schema_to_text_input(layer);
    let Ok(shaped) = layout_text(&input, reg) else {
        return layer.clone();
    };
    let mut next = layer.clone();
    let new_w = if layer.text_resize == TextResize::WidthHeight {
        shaped.natural_width.max(1.0)
    } else {
        layer.width
    };
    let new_h = shaped.natural_height.max(1.0);

    // Preserve horizontal/vertical alignment anchor.
    let dx = match layer.text_align {
        TextAlign::Left => 0.0,
        TextAlign::Center => (layer.width - new_w) / 2.0,
        TextAlign::Right => layer.width - new_w,
    };
    let dy = match layer.vertical_align {
        VerticalAlign::Top => 0.0,
        VerticalAlign::Middle => (layer.height - new_h) / 2.0,
        VerticalAlign::Bottom => layer.height - new_h,
    };
    next.x = ((layer.x + dx) * 1e6).round() / 1e6;
    next.y = ((layer.y + dy) * 1e6).round() / 1e6;
    next.width = new_w;
    next.height = new_h;
    next
}

/// Size a newly created text layer to fit its words on one line (wrapping at safe zone if needed)
/// when neither `width` nor `textResize` was explicitly supplied.
pub fn fit_new_text(
    layer: Layer,
    properties: &Map<String, Value>,
    scene: &Scene,
    fonts: Option<&FontRegistry>,
) -> Layer {
    if layer.layer_type != LayerType::Text
        || properties.contains_key("width")
        || properties.contains_key("textResize")
    {
        return layer;
    }
    let Some(reg) = fonts else {
        return layer;
    };
    let safe = safe_area(scene.width, scene.height);
    let safe_left = safe.x;
    let safe_right = safe.x + safe.width;

    let mut probe_one = layer.clone();
    probe_one.text_resize = TextResize::WidthHeight;
    let one = resize_text_layer_schema(&probe_one, Some(reg));
    let room = (safe_right - layer.x.min(safe_right - 1.0).max(safe_left)).max(1.0);
    if one.width <= room {
        let mut out = layer;
        out.text_resize = TextResize::WidthHeight;
        out.width = one.width;
        out.height = one.height;
        return out;
    }
    let mut probe_wrap = layer.clone();
    probe_wrap.text_resize = TextResize::Height;
    probe_wrap.width = room.round().max(1.0);
    let wrapped = resize_text_layer_schema(&probe_wrap, Some(reg));
    let mut out = layer;
    out.text_resize = TextResize::Height;
    out.width = room.round().max(1.0);
    out.height = wrapped.height;
    out
}

const TEXT_STYLE_KEYS: &[&str] = &[
    "fontFamily",
    "fontSource",
    "fontWeight",
    "fontStyle",
    "fontSize",
    "fill",
    "letterSpacing",
];

/// Patch a text layer: replacing `text` resets `textStyleRanges` unless explicitly provided, and
/// whole-layer style keys clear matching range overrides.
pub fn patch_text_layer(layer: &Layer, patch: &Map<String, Value>) -> Result<Layer, OpsError> {
    if layer.layer_type != LayerType::Text {
        return apply_json_patch_to_layer(layer, patch);
    }
    let mut next = layer.clone();
    if let Some(new_text) = patch.get("text").and_then(Value::as_str)
        && new_text != layer.text
    {
        next.text = new_text.to_string();
        if !patch.contains_key("textStyleRanges") && layer.text_style_ranges.is_some() {
            next.text_style_ranges = Some(Vec::new());
        }
    }
    if !patch.contains_key("textStyleRanges") {
        let cleared_keys: Vec<&str> = patch
            .keys()
            .filter(|k| TEXT_STYLE_KEYS.contains(&k.as_str()))
            .map(String::as_str)
            .collect();
        if !cleared_keys.is_empty()
            && let Some(ref mut ranges) = next.text_style_ranges
        {
            for r in ranges.iter_mut() {
                for &k in &cleared_keys {
                    match k {
                        "fontFamily" => r.style.font_family = None,
                        "fontSource" => r.style.font_source = None,
                        "fontWeight" => r.style.font_weight = None,
                        "fontStyle" => r.style.font_style = None,
                        "fontSize" => r.style.font_size = None,
                        "fill" => r.style.fill = None,
                        "letterSpacing" => r.style.letter_spacing = None,
                        _ => {}
                    }
                }
            }
            ranges.retain(|r| {
                r.style.font_family.is_some()
                    || r.style.font_source.is_some()
                    || r.style.font_weight.is_some()
                    || r.style.font_style.is_some()
                    || r.style.font_size.is_some()
                    || r.style.fill.is_some()
                    || r.style.letter_spacing.is_some()
                    || r.style.rotation.is_some()
                    || r.style.baseline_shift.is_some()
                    || r.style.scale_x.is_some()
                    || r.style.scale_y.is_some()
            });
            if ranges.is_empty() {
                next.text_style_ranges = None;
            }
        }
    }
    apply_json_patch_to_layer(&next, patch)
}

/// Apply `style_text_range` to a text layer using `kino_text::apply_text_style_range`.
pub fn apply_style_text_range(
    layer: &Layer,
    start_utf16: usize,
    end_utf16: usize,
    style_val: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<Layer, OpsError> {
    let style_obj = style_val
        .as_object()
        .ok_or_else(|| OpsError::Operation("style_text_range needs a style object.".to_string()))?;
    let mut patch = TextStyleOverrides::default();
    if let Some(v) = style_obj.get("fontFamily").and_then(Value::as_str) {
        patch.font_family = Some(v.to_string());
    }
    if let Some(v) = style_obj.get("fontSource").and_then(Value::as_str) {
        patch.font_source = Some(v.to_string());
    }
    if let Some(v) = style_obj.get("fontWeight").and_then(Value::as_f64) {
        patch.font_weight = Some(v);
    }
    if let Some(v) = style_obj.get("fontStyle").and_then(Value::as_str) {
        patch.font_style = Some(if v == "italic" {
            kino_text::FontStyle::Italic
        } else {
            kino_text::FontStyle::Normal
        });
    }
    if let Some(v) = style_obj.get("fontSize").and_then(Value::as_f64) {
        patch.font_size = Some(v);
    }
    if let Some(v) = style_obj.get("fill").and_then(Value::as_str) {
        patch.fill = Some(v.to_string());
    }
    if let Some(v) = style_obj.get("letterSpacing").and_then(Value::as_f64) {
        patch.letter_spacing = Some(v);
    }
    if let Some(v) = style_obj.get("rotation").and_then(Value::as_f64) {
        patch.rotation = Some(v);
    }
    if let Some(v) = style_obj.get("baselineShift").and_then(Value::as_f64) {
        patch.baseline_shift = Some(v);
    }
    if let Some(v) = style_obj.get("scaleX").and_then(Value::as_f64) {
        patch.scale_x = Some(v);
    }
    if let Some(v) = style_obj.get("scaleY").and_then(Value::as_f64) {
        patch.scale_y = Some(v);
    }

    let existing: Vec<TextRangeKt> = layer
        .text_style_ranges
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|r| TextRangeKt {
            start: r.start,
            end: r.end,
            style: TextStyleOverrides {
                font_family: r.style.font_family.clone(),
                font_source: r.style.font_source.clone(),
                font_weight: r.style.font_weight,
                font_style: r.style.font_style.map(|s| match s {
                    kino_schema::FontStyle::Normal => kino_text::FontStyle::Normal,
                    kino_schema::FontStyle::Italic => kino_text::FontStyle::Italic,
                }),
                font_size: r.style.font_size,
                fill: r.style.fill.as_ref().and_then(|p| match p {
                    Paint::Solid(s) => Some(s.clone()),
                    _ => None,
                }),
                letter_spacing: r.style.letter_spacing,
                rotation: r.style.rotation,
                baseline_shift: r.style.baseline_shift,
                scale_x: r.style.scale_x,
                scale_y: r.style.scale_y,
            },
        })
        .collect();

    let updated = apply_text_style_range(&layer.text, &existing, start_utf16, end_utf16, &patch)
        .map_err(|e| OpsError::Operation(e.to_string()))?;

    let mut next = layer.clone();
    next.text_style_ranges = if updated.is_empty() {
        None
    } else {
        Some(
            updated
                .into_iter()
                .map(|r| TextStyleRange {
                    start: r.start,
                    end: r.end,
                    style: TextRangeStyle {
                        font_family: r.style.font_family,
                        font_source: r.style.font_source,
                        font_weight: r.style.font_weight,
                        font_style: r.style.font_style.map(|s| match s {
                            kino_text::FontStyle::Normal => kino_schema::FontStyle::Normal,
                            kino_text::FontStyle::Italic => kino_schema::FontStyle::Italic,
                        }),
                        font_size: r.style.font_size,
                        fill: r.style.fill.map(Paint::Solid),
                        letter_spacing: r.style.letter_spacing,
                        rotation: r.style.rotation,
                        baseline_shift: r.style.baseline_shift,
                        scale_x: r.style.scale_x,
                        scale_y: r.style.scale_y,
                        extra: BTreeMap::new(),
                    },
                })
                .collect(),
        )
    };
    Ok(resize_text_layer_schema(&next, fonts))
}

/// Convert a rectangle, star, or non-donut ellipse into a vector path layer.
pub fn convert_layer_to_shape(layer: &Layer) -> Result<Layer, OpsError> {
    let shape = match layer.layer_type {
        LayerType::Rectangle => ParametricShape::Rectangle(RectangleSpec {
            width: layer.width,
            height: layer.height,
            radius: layer.radius,
            corner_radii: layer.corner_radii,
        }),
        LayerType::Ellipse => ParametricShape::Ellipse(EllipseSpec {
            width: layer.width,
            height: layer.height,
            donut: layer.donut,
            sweep: layer.sweep,
            start_angle: layer.start_angle,
        }),
        LayerType::Star => ParametricShape::Star(StarSpec {
            width: layer.width,
            height: layer.height,
            spikes: layer.spikes,
            star_thickness: layer.star_thickness,
        }),
        other => {
            return Err(OpsError::Operation(format!(
                "Cannot convert to shape: layer type \"{}\" cannot be converted; only rectangles, stars, and eligible ellipses are supported.",
                other.as_str()
            )));
        }
    };
    if !can_convert_to_shape(&shape) {
        return Err(OpsError::Operation(
            "Cannot convert to shape: a full donut ellipse cannot be converted; only rectangles, stars, and eligible ellipses are supported."
                .to_string(),
        ));
    }
    let (path, _bounds) =
        convert_to_shape_path(&shape).map_err(|e| OpsError::Operation(e.to_string()))?;
    let mut converted = layer.clone();
    converted.converted_from = Some(layer.layer_type.as_str().to_string());
    converted.layer_type = LayerType::Path;
    converted.path = path;
    converted.path_bounds = Some(PathBounds {
        x: Some(0.0),
        y: Some(0.0),
        width: layer.width,
        height: layer.height,
    });
    Ok(converted)
}

/// Result of `outline_text_layers`.
#[derive(Debug, Clone)]
pub struct OutlineTextResult {
    pub hidden: Layer,
    pub group: Layer,
    pub letters: Vec<Layer>,
}

const OUTLINE_PAINT_KEYS: &[&str] = &[
    "fill",
    "fillEnabled",
    "stroke",
    "strokeWidth",
    "strokeAlign",
    "shadow",
    "shadows",
    "strokes",
    "blur",
];

fn animation_property_keys(anim: &Animation) -> Vec<String> {
    let mut out = Vec::new();
    match anim {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            out.extend(t.from.keys().cloned());
            out.extend(t.to.keys().cloned());
        }
        Animation::Composed(c) => {
            for m in &c.animations {
                out.extend(animation_property_keys(m));
            }
        }
        _ => {}
    }
    out
}

/// Convert a text layer into per-letter vector path layers inside a group.
pub fn outline_text_layers(
    layer: &Layer,
    fonts: Option<&FontRegistry>,
) -> Result<OutlineTextResult, OpsError> {
    if layer.layer_type != LayerType::Text {
        return Err(OpsError::Operation(format!(
            "outline_text needs a text layer; {} is a {} layer.",
            layer.name,
            layer.layer_type.as_str()
        )));
    }
    let reg = fonts.ok_or_else(|| {
        OpsError::Operation(format!(
            "outline_text needs loaded fonts to outline {}.",
            layer.name
        ))
    })?;

    let mut group = create_layer_with_id(LayerType::Group, Uuid::new_v4().to_string());
    group.name = format!("{} outlines", layer.name);
    group.parent_id = layer.parent_id.clone();
    group.x = layer.x;
    group.y = layer.y;
    group.width = layer.width;
    group.height = layer.height;
    group.rotation = layer.rotation;
    group.scale_x = layer.scale_x;
    group.scale_y = layer.scale_y;
    group.skew_x = layer.skew_x;
    group.skew_y = layer.skew_y;
    group.anchor = layer.anchor;
    group.rotate_x = layer.rotate_x;
    group.rotate_y = layer.rotate_y;
    group.perspective = layer.perspective;
    group.opacity = layer.opacity;
    group.blend_mode = layer.blend_mode.clone();
    group.playback_windows = layer.playback_windows.clone();

    let mut adjusted_anims = Vec::with_capacity(layer.animations.len());
    for anim in &layer.animations {
        let mut copy = anim.clone();
        if let Animation::In(ref mut t) | Animation::Out(ref mut t) | Animation::Custom(ref mut t) =
            copy
            && t.unit.unwrap_or(kino_schema::TextUnit::Layer) == kino_schema::TextUnit::Layer
            && t.text_clip.is_none()
        {
            t.text_anchor = None;
            if let Some(ref mut p) = t.preset
                && p.text == Some(true)
            {
                p.text = Some(false);
            }
        }
        adjusted_anims.push(copy);
    }

    let text_only: Vec<&Animation> = adjusted_anims
        .iter()
        .filter(|a| {
            let unit_non_layer = match a {
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                    t.unit.unwrap_or(kino_schema::TextUnit::Layer) != kino_schema::TextUnit::Layer
                }
                _ => false,
            };
            unit_non_layer || !is_animation_compatible(&group, a)
        })
        .collect();
    if !text_only.is_empty() {
        let names: Vec<&str> = text_only.iter().map(|a| a.name()).collect();
        return Err(OpsError::Operation(format!(
            "outline_text: {} has animations only text can play ({}); delete them first, then outline it.",
            layer.name,
            names.join(", ")
        )));
    }

    let paints_only = |anim: &Animation| -> bool {
        let keys = animation_property_keys(anim);
        !keys.is_empty()
            && keys
                .iter()
                .all(|k| OUTLINE_PAINT_KEYS.contains(&k.as_str()))
    };

    group.animations = adjusted_anims
        .iter()
        .filter(|a| !paints_only(a))
        .map(fresh_animation_ids)
        .collect();

    let input = schema_to_text_input(layer);
    let shaped = layout_text(&input, reg).map_err(|e| OpsError::Operation(e.to_string()))?;
    let units = text_units(&shaped, TextUnitMode::Letters);
    let mut letters = Vec::new();

    for unit in units {
        let Some(outlined) = outline_glyphs(&unit.glyphs) else {
            continue;
        };
        let mut letter = create_layer_with_id(LayerType::Path, Uuid::new_v4().to_string());
        let trimmed = unit.text.trim();
        letter.name = if trimmed.is_empty() {
            unit.text.clone()
        } else {
            trimmed.to_string()
        };
        letter.parent_id = Some(group.id.clone());
        letter.x = outlined.x;
        letter.y = outlined.y;
        letter.width = outlined.width.max(0.001);
        letter.height = outlined.height.max(0.001);
        letter.path = outlined.svg_path;
        letter.path_bounds = Some(PathBounds {
            x: Some(0.0),
            y: Some(0.0),
            width: outlined.width.max(0.001),
            height: outlined.height.max(0.001),
        });
        letter.fill = unit
            .glyphs
            .iter()
            .find_map(|g| g.fill.as_ref().map(|c| Paint::Solid(c.clone())))
            .unwrap_or_else(|| layer.fill.clone());
        letter.fill_enabled = layer.fill_enabled;
        letter.stroke = layer.stroke.clone();
        letter.stroke_width = layer.stroke_width;
        letter.stroke_align = layer.stroke_align;
        letter.shadow = layer.shadow.clone();
        letter.shadows = layer.shadows.clone();
        letter.strokes = layer.strokes.clone();
        letter.blur = layer.blur;
        letter.animations = adjusted_anims
            .iter()
            .filter(|a| paints_only(a))
            .map(fresh_animation_ids)
            .collect();
        letters.push(letter);
    }

    if letters.is_empty() {
        return Err(OpsError::Operation(format!(
            "outline_text: {} has no letters with outlines to convert.",
            layer.name
        )));
    }

    let mut hidden = layer.clone();
    hidden.visible = false;
    Ok(OutlineTextResult {
        hidden,
        group,
        letters,
    })
}

// ---------------------------------------------------------------------------
// Script layer patch
// ---------------------------------------------------------------------------

fn animated_script_inputs(layer: &Layer) -> HashMap<String, Vec<String>> {
    let mut found: HashMap<String, Vec<String>> = HashMap::new();
    fn visit(anim: &Animation, found: &mut HashMap<String, Vec<String>>) {
        match anim {
            Animation::Composed(c) => {
                for child in &c.animations {
                    visit(child, found);
                }
            }
            Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                let mut sides: Vec<&BTreeMap<String, Value>> = vec![&t.from, &t.to];
                if let Some(ref keys) = t.keys {
                    for k in keys {
                        sides.push(&k.value);
                    }
                }
                for side in sides {
                    if let Some(obj) = side.get("values").and_then(Value::as_object) {
                        for key in obj.keys() {
                            let entry = found.entry(key.clone()).or_default();
                            let label = if t.name.is_empty() {
                                t.id.clone()
                            } else {
                                t.name.clone()
                            };
                            if !entry.contains(&label) {
                                entry.push(label);
                            }
                        }
                    }
                }
            }
            _ => {}
        }
    }
    for a in &layer.animations {
        visit(a, &mut found);
    }
    found
}

/// Merge `values` and validate removed `inputs` on a script layer.
pub fn script_patch(
    layer: &Layer,
    properties: &Map<String, Value>,
) -> Result<Map<String, Value>, OpsError> {
    if layer.layer_type != LayerType::Script {
        return Ok(properties.clone());
    }
    let mut patch = properties.clone();
    let mut values: Map<String, Value> = layer
        .values
        .as_ref()
        .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
        .unwrap_or_default();

    if let Some(new_inputs) = patch.get("inputs").and_then(Value::as_array) {
        let kept: HashSet<&str> = new_inputs
            .iter()
            .filter_map(|v| v.get("key").and_then(Value::as_str))
            .collect();
        let used = animated_script_inputs(layer);
        for old in layer.inputs.as_deref().unwrap_or(&[]) {
            let Some(key) = old.get("key").and_then(Value::as_str) else {
                continue;
            };
            if kept.contains(key) {
                continue;
            }
            if let Some(anims) = used.get(key) {
                let quoted: Vec<String> = anims.iter().map(|n| format!("\"{n}\"")).collect();
                return Err(OpsError::Operation(format!(
                    "Input \"{key}\" can't be removed: the animation {} still moves it. Delete that animation or take \"{key}\" out of it first.",
                    quoted.join(", ")
                )));
            }
            values.remove(key);
        }
    }

    if let Some(raw_vals) = patch.get("values") {
        let Some(obj) = raw_vals.as_object() else {
            return Err(OpsError::Operation(
                "values must be an object {key: value}; it merges into the layer's current values"
                    .to_string(),
            ));
        };
        for (k, v) in obj {
            values.insert(k.clone(), v.clone());
        }
    }

    if patch.contains_key("values") || patch.contains_key("inputs") {
        patch.insert("values".to_string(), Value::Object(values));
    }
    Ok(patch)
}

// ---------------------------------------------------------------------------
// Project settings & waivers
// ---------------------------------------------------------------------------

/// Validate `shutterAngle` (`0..=360`).
pub fn normalize_shutter_angle(value: Option<&Value>) -> Result<Option<f64>, OpsError> {
    let Some(v) = value else {
        return Ok(None);
    };
    if v.is_null() {
        return Ok(None);
    }
    let Some(angle) = v.as_f64() else {
        return Err(OpsError::Operation(
            "shutterAngle must be a number of degrees from 0 to 360 (180 is the film look, 0 is off)."
                .to_string(),
        ));
    };
    if !angle.is_finite() || !(0.0..=360.0).contains(&angle) {
        return Err(OpsError::Operation(
            "shutterAngle must be a number of degrees from 0 to 360 (180 is the film look, 0 is off)."
                .to_string(),
        ));
    }
    Ok(Some(angle))
}

/// Apply `update_project` properties to `document`.
pub fn apply_project_update(
    document: &mut Document,
    properties: Option<&Map<String, Value>>,
) -> Result<(), OpsError> {
    let Some(props) = properties.filter(|m| !m.is_empty()) else {
        return Err(OpsError::Operation(
            "update_project needs properties, such as {videoType:\"promo\"} or {rhythm:{bpm:120, offset:0}}."
                .to_string(),
        ));
    };
    for (key, value) in props {
        let lower = key.to_ascii_lowercase();
        if matches!(
            lower.as_str(),
            "motionblur" | "motion_blur" | "shutter" | "motionsamples"
        ) {
            return Err(OpsError::Operation(format!(
                "update_project has no {key}: motion blur is {{shutterAngle:180}} (degrees, 0 to 360; 0 is off)."
            )));
        }
        match key.as_str() {
            "name" => {
                let s = value.as_str().ok_or_else(|| {
                    OpsError::Operation("update_project name must be a string.".to_string())
                })?;
                document.name = s.to_string();
            }
            "videoType" => {
                if value.is_null() {
                    document.video_type = None;
                } else {
                    let vt: VideoType = serde_json::from_value(value.clone())
                        .map_err(|e| OpsError::Operation(format!("Invalid videoType: {e}")))?;
                    document.video_type = Some(vt);
                }
            }
            "rhythm" => {
                if value.is_null() {
                    document.rhythm = None;
                } else {
                    let r: Rhythm = serde_json::from_value(value.clone())
                        .map_err(|e| OpsError::Operation(format!("Invalid rhythm: {e}")))?;
                    document.rhythm = Some(r);
                }
            }
            "fps" => {
                if value.is_null() {
                    document.fps = None;
                } else {
                    let fps = FrameRate::from_value(value).ok_or_else(|| {
                        OpsError::Operation(
                            "update_project fps is not a supported frame rate.".to_string(),
                        )
                    })?;
                    document.fps = Some(fps);
                }
            }
            "shutterAngle" => {
                document.shutter_angle = normalize_shutter_angle(Some(value))?;
            }
            "duration" => {
                return Err(OpsError::Operation(
                    "The length belongs to a scene: update_scene {scene, properties:{duration}} (seconds)."
                        .to_string(),
                ));
            }
            other => {
                return Err(OpsError::Operation(format!(
                    "update_project can change name, videoType, rhythm, fps, shutterAngle; not {other}."
                )));
            }
        }
    }
    Ok(())
}

fn extract_waiver_targets(op: &Map<String, Value>) -> Result<(String, Vec<String>), OpsError> {
    let code = op
        .get("code")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            OpsError::Operation(
                "A waiver needs code: the check rule to accept, such as reading_time.".to_string(),
            )
        })?
        .to_string();
    let target_val = op.get("target").ok_or_else(|| {
        OpsError::Operation(
            "A waiver needs target: a layer, a scene, or a list of them.".to_string(),
        )
    })?;
    let mut targets = Vec::new();
    match target_val {
        Value::String(s) if !s.is_empty() => targets.push(s.clone()),
        Value::Array(arr) if !arr.is_empty() => {
            for item in arr {
                let s = item.as_str().filter(|s| !s.is_empty()).ok_or_else(|| {
                    OpsError::Operation(
                        "A waiver needs target: a layer, a scene, or a list of them.".to_string(),
                    )
                })?;
                if !targets.iter().any(|t| t == s) {
                    targets.push(s.to_string());
                }
            }
        }
        _ => {
            return Err(OpsError::Operation(
                "A waiver needs target: a layer, a scene, or a list of them.".to_string(),
            ));
        }
    }
    Ok((code, targets))
}

/// Check rules that cannot be silenced across the whole video with a wildcard (`"*"` or `"all"`)
/// waiver. Agents must fix the underlying timing, framing, legibility, or craft issue instead
/// (or justify a specific layer target where the rule allows it).
pub const NO_WILDCARD_WAIVER_CODES: &[&str] = &[
    "off_beat",
    "repetitive_motion",
    "monotone_caption_layout",
    "fake_ui_mockup",
    "void_text_monologue",
    "crop_no_subject",
    "hook_readable",
    "music_stall",
    "held_static",
    "contrast",
    "out_of_bounds",
    "audio_clipping",
    "clipping",
];

/// Maximum number of project-wide wildcard (`"*"` or `"all"`) waivers kept on one project.
pub const MAX_WILDCARD_WAIVERS: usize = 4;

fn is_wildcard_waiver_target(target: &str) -> bool {
    let trimmed = target.trim();
    trimmed == "*" || trimmed.eq_ignore_ascii_case("all")
}

/// Add or replace quality check waivers.
pub fn with_waiver(
    existing: Option<&[CheckWaiver]>,
    op: &Map<String, Value>,
) -> Result<Vec<CheckWaiver>, OpsError> {
    let (code, targets) = extract_waiver_targets(op)?;
    let has_wildcard_target = targets.iter().any(|t| is_wildcard_waiver_target(t));
    if has_wildcard_target
        && NO_WILDCARD_WAIVER_CODES.contains(&code.trim().to_ascii_lowercase().as_str())
    {
        return Err(OpsError::Operation(format!(
            "waive_check cannot use target \"*\" for '{code}'. Fix the underlying timing, framing, or craft issue (try check {{fix:\"auto\"}} or vary the edit) instead of silencing '{code}' across the whole video."
        )));
    }
    let reason = op
        .get("reason")
        .and_then(Value::as_str)
        .filter(|s| !s.trim().is_empty())
        .ok_or_else(|| {
            OpsError::Operation(
                "waive_check needs reason: why this finding is fine in this video.".to_string(),
            )
        })?
        .to_string();
    let slot: Option<String> = op
        .get("detail")
        .and_then(Value::as_str)
        .map(|s| {
            s.trim()
                .to_ascii_lowercase()
                .chars()
                .take(80)
                .collect::<String>()
        })
        .filter(|s| !s.is_empty());

    let target_set: HashSet<&str> = targets.iter().map(String::as_str).collect();
    let mut next: Vec<CheckWaiver> = existing
        .unwrap_or(&[])
        .iter()
        .filter(|w| {
            w.code != code
                || !target_set.contains(w.target.as_str())
                || slot
                    .as_ref()
                    .is_some_and(|s| w.detail.as_deref().unwrap_or("") != s)
        })
        .cloned()
        .collect();
    for t in &targets {
        next.push(CheckWaiver {
            code: code.clone(),
            target: t.clone(),
            reason: reason.clone(),
            detail: slot.clone(),
            extra: BTreeMap::new(),
        });
    }
    let wildcard_count = next
        .iter()
        .filter(|w| is_wildcard_waiver_target(&w.target))
        .count();
    if has_wildcard_target && wildcard_count > MAX_WILDCARD_WAIVERS {
        return Err(OpsError::Operation(format!(
            "waive_check would make {wildcard_count} wildcard (\"*\") waivers; a project keeps at most {MAX_WILDCARD_WAIVERS}. Fix the underlying findings (try check {{fix:\"auto\"}}) or name the places in one waiver: targets:[\"L3\", \"L9\"] or a pattern such as \"room-*\"."
        )));
    }
    if next.len() > MAX_WAIVERS {
        return Err(OpsError::Operation(format!(
            "waive_check would make {} waivers ({} from this target); a project keeps at most {MAX_WAIVERS}. Name fewer layers, or the scene when the rule allows a scene waiver (face, crop and viewer rules name layers only).",
            next.len(),
            targets.len()
        )));
    }
    Ok(next)
}

/// Remove quality check waivers.
pub fn without_waiver(
    existing: Option<&[CheckWaiver]>,
    op: &Map<String, Value>,
) -> Result<Vec<CheckWaiver>, OpsError> {
    let (code, targets) = extract_waiver_targets(op)?;
    let target_set: HashSet<&str> = targets.iter().map(String::as_str).collect();
    Ok(existing
        .unwrap_or(&[])
        .iter()
        .filter(|w| w.code != code || !target_set.contains(w.target.as_str()))
        .cloned()
        .collect())
}

/// Prune waivers whose target layer was deleted or changed its media `src` (`keptWaivers`).
pub fn kept_waivers(before: &Document, after: &Document) -> Vec<CheckWaiver> {
    let layer_files = |doc: &Document| -> HashMap<String, String> {
        let mut map: HashMap<String, String> = HashMap::new();
        for scene in &doc.scenes {
            for layer in &scene.layers {
                map.entry(layer.id.clone())
                    .and_modify(|s| {
                        s.push('\n');
                        s.push_str(&layer.src);
                    })
                    .or_insert_with(|| layer.src.clone());
            }
        }
        map
    };
    let had: HashSet<(String, String)> = before
        .check_waivers
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .map(|w| (w.code.clone(), w.target.clone()))
        .collect();
    let was = layer_files(before);
    let now = layer_files(after);

    after
        .check_waivers
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|w| {
            !had.contains(&(w.code.clone(), w.target.clone()))
                || !was.contains_key(&w.target)
                || now.get(&w.target) == was.get(&w.target)
        })
        .cloned()
        .collect()
}

// ---------------------------------------------------------------------------
// Scene finish & letterbox normalization
// ---------------------------------------------------------------------------

/// Normalize `properties.finish` on `update_scene`.
pub fn normalize_scene_finish_value(value: &Value) -> Result<Option<SceneFinish>, OpsError> {
    if value.is_null() || value == &Value::Bool(false) {
        return Ok(None);
    }
    if value == &Value::Bool(true) {
        return Ok(Some(SceneFinish::start_preset()));
    }
    if value.is_object() {
        let parsed: SceneFinish = serde_json::from_value(value.clone())
            .map_err(|e| OpsError::Operation(format!("update_scene properties.finish {e}")))?;
        return Ok(Some(parsed));
    }
    Err(OpsError::Operation(
        "update_scene properties.finish must be true, false, null, or a finish settings object."
            .to_string(),
    ))
}

/// Normalize `properties.letterbox` on `update_scene`.
pub fn normalize_letterbox_value(value: &Value) -> Result<Option<f64>, OpsError> {
    if value.is_null() || value == &Value::Bool(false) {
        return Ok(None);
    }
    if value == &Value::Bool(true) {
        return Ok(Some(2.39));
    }
    let Some(num) = value.as_f64() else {
        return Err(OpsError::Operation(format!(
            "update_scene properties.letterbox must be a ratio from {LETTERBOX_MIN} to {LETTERBOX_MAX}, 0, or false."
        )));
    };
    if num == 0.0 {
        return Ok(None);
    }
    if !num.is_finite() || !(LETTERBOX_MIN..=LETTERBOX_MAX).contains(&num) {
        return Err(OpsError::Operation(format!(
            "update_scene properties.letterbox must be a ratio from {LETTERBOX_MIN} to {LETTERBOX_MAX}."
        )));
    }
    Ok(Some(num))
}

// ---------------------------------------------------------------------------
// Scene length & board auto-follow
// ---------------------------------------------------------------------------

pub const BOARD_FOLLOW_SECONDS: f64 = 1.0;

/// Speed and clip time belong to the file's own frames, so a longer scene never stretches them.
pub fn changes_speed(anim: &Animation) -> bool {
    match anim {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => ["speed", "clipTime"]
            .iter()
            .any(|key| t.from.contains_key(*key) || t.to.contains_key(*key)),
        _ => false,
    }
}

fn spans_scene(anim: &Animation, length: f64, frame: f64) -> bool {
    if changes_speed(anim) {
        return false;
    }
    match anim {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            if t.stagger.is_some_and(|s| s > 0.0) || t.delays.is_some() || t.range.is_some() {
                return false;
            }
            t.start.abs() <= frame && (t.start + t.duration - length).abs() <= frame
        }
        Animation::Effect(e) => {
            e.start.abs() <= frame && (e.start + e.duration - length).abs() <= frame
        }
        _ => false,
    }
}

/// Stretch whole-scene animations when a scene's duration changes.
pub fn follow_scene_length(scene: &mut Scene, was: f64, fps: f64) -> Vec<Value> {
    let now = scene.duration;
    let frame = 1.0 / if fps > 0.0 { fps } else { 30.0 };
    if !was.is_finite() || was <= 0.0 || !now.is_finite() || now <= 0.0 || (now - was).abs() < 1e-6
    {
        return Vec::new();
    }
    let mut moved = Vec::new();
    let mut follow_list = |owner: &str, list: &mut Vec<Animation>| {
        for anim in list.iter_mut() {
            if !spans_scene(anim, was, frame) {
                continue;
            }
            moved.push(serde_json::json!({
                "layerId": owner,
                "animationId": anim.id(),
                "name": anim.name(),
                "to": round3(now),
            }));
            match anim {
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                    t.start = 0.0;
                    t.duration = round3(now);
                }
                Animation::Effect(e) => {
                    e.start = 0.0;
                    e.duration = round3(now);
                }
                _ => {}
            }
        }
    };
    follow_list("background", &mut scene.background_animations);
    for layer in &mut scene.layers {
        let lid = layer.id.clone();
        follow_list(&lid, &mut layer.animations);
    }
    moved
}

/// Snapshot of board span before operations run.
#[derive(Debug, Clone)]
pub struct BoardSpanSnapshot {
    pub scene_id: String,
    pub rev: u64,
    pub end: f64,
    pub music: Option<String>,
}

fn board_end_of(document: &Document) -> Option<(String, f64, Option<String>)> {
    let main = document
        .scenes
        .iter()
        .find(|s| !s.is_component)
        .or_else(|| document.scenes.first())?;
    let music = document.board.as_ref().and_then(|b| {
        b.extra
            .get("music")
            .and_then(Value::as_str)
            .map(String::from)
    });
    let end = if let Some(ref m_id) = music {
        main.layers
            .iter()
            .find(|l| &l.id == m_id)
            .and_then(|l| media_playback_range(l, main.duration).map(|r| r.end))
            .unwrap_or(main.duration)
    } else {
        main.duration
    };
    Some((main.id.clone(), end, music))
}

pub fn board_span_before(document: &Document) -> Option<BoardSpanSnapshot> {
    let board = document.board.as_ref()?;
    if board.shots.is_empty() {
        return None;
    }
    let (scene_id, end, music) = board_end_of(document)?;
    let last = board.shots.last()?;
    let last_end = last.cue + last.dur;
    if (last_end - end).abs() > 1.0 / 30.0 + 1e-6 {
        return None;
    }
    Some(BoardSpanSnapshot {
        scene_id,
        rev: board.rev,
        end,
        music,
    })
}

/// Adjust the board's last shot after a small length change.
pub fn follow_board_length(
    document: &mut Document,
    before: Option<&BoardSpanSnapshot>,
) -> Option<Value> {
    let before = before?;
    let board = document.board.as_ref()?;
    if board.shots.is_empty() || board.rev != before.rev {
        return None;
    }
    let (scene_id, now_end, now_music) = board_end_of(document)?;
    if scene_id != before.scene_id || now_music != before.music {
        return None;
    }
    let delta = now_end - before.end;
    let one_frame = 1.0 / 30.0;
    if delta.abs() <= one_frame {
        return None;
    }
    if delta.abs() > BOARD_FOLLOW_SECONDS {
        return Some(serde_json::json!({
            "refused": "too long",
            "from": round3(before.end),
            "to": round3(now_end),
        }));
    }
    let shot_count = board.shots.len();
    let last = board.shots.last()?;
    let new_dur = round3(now_end - last.cue);
    if !new_dur.is_finite() || new_dur <= one_frame {
        return None;
    }
    let old_end = round3(last.cue + last.dur);
    let new_end = round3(last.cue + new_dur);
    if let Some(ref mut b) = document.board {
        if let Some(last_mut) = b.shots.last_mut() {
            last_mut.dur = new_dur;
        }
        b.rev += 1;
    }
    Some(serde_json::json!({
        "shot": shot_count,
        "from": old_end,
        "to": new_end,
    }))
}

/// Follow full-frame layers whose Hide was at the old scene end.
pub fn follow_last_layers(scene: &mut Scene, was: f64, fps: f64) -> Option<Value> {
    let now = scene.duration;
    let frame = 1.0 / if fps > 0.0 { fps } else { 30.0 };
    if !was.is_finite() || was <= 0.0 || !now.is_finite() || now <= 0.0 || (now - was).abs() < 1e-6
    {
        return None;
    }
    let too_long = now - was > BOARD_FOLLOW_SECONDS + 1e-6;
    let scene_w = scene.width;
    let scene_h = scene.height;
    let mut moved = Vec::new();
    let mut left = Vec::new();

    for layer in &mut scene.layers {
        if layer.layer_type == LayerType::Audio {
            continue;
        }
        let hide_idx = layer
            .animations
            .iter()
            .position(|a| matches!(a, Animation::Hide(v) if (v.start - was).abs() <= 1.5 * frame));
        let Some(hi) = hide_idx else {
            continue;
        };
        let hide_start = layer.animations[hi].start();
        let hide_id = layer.animations[hi].id().to_string();
        let is_full_frame = layer.visible
            && layer.x <= 2.0
            && layer.y <= 2.0
            && layer.x + layer.width >= scene_w - 2.0
            && layer.y + layer.height >= scene_h - 2.0;
        let others: Vec<_> = ordered_visibility_operations(&layer.animations)
            .into_iter()
            .filter(|op| op.start >= now - 1e-6 && (op.start - hide_start).abs() > 1e-9)
            .collect();
        if !is_full_frame {
            left.push(serde_json::json!({
                "layerId": layer.id,
                "why": "not a full-frame picture",
            }));
        } else if !others.is_empty() {
            left.push(serde_json::json!({
                "layerId": layer.id,
                "why": format!("another Hide or Show at {} s", others[0].start),
            }));
        } else if too_long {
            left.push(serde_json::json!({
                "layerId": layer.id,
                "why": format!(
                    "the scene grew {} s, past the {} s a last shot follows",
                    round3(now - was),
                    BOARD_FOLLOW_SECONDS
                ),
            }));
        } else {
            if let Animation::Hide(ref mut v) = layer.animations[hi] {
                v.start = round3(now);
            }
            moved.push(serde_json::json!({
                "layerId": layer.id,
                "animationId": hide_id,
                "from": round3(hide_start),
                "to": round3(now),
            }));
        }
    }

    if moved.is_empty() && left.is_empty() {
        return None;
    }
    let more = moved.len().saturating_sub(12) + left.len().saturating_sub(12);
    moved.truncate(12);
    left.truncate(12);
    Some(serde_json::json!({
        "moved": moved,
        "left": left,
        "more": more,
    }))
}

// ---------------------------------------------------------------------------
// Behavior link baking
// ---------------------------------------------------------------------------

/// Per-band onset hit curves (`0.0..=1.0`) matching `AudioBands.hits` (`.bands` sidecar).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundBandHits {
    #[serde(default)]
    pub all: Vec<f64>,
    #[serde(default)]
    pub low: Vec<f64>,
    #[serde(default)]
    pub mid: Vec<f64>,
    #[serde(default)]
    pub high: Vec<f64>,
}

impl SoundBandHits {
    pub fn band(&self, band: kino_schema::AudioBand) -> &[f64] {
        match band {
            kino_schema::AudioBand::All => &self.all,
            kino_schema::AudioBand::Low => &self.low,
            kino_schema::AudioBand::Mid => &self.mid,
            kino_schema::AudioBand::High => &self.high,
        }
    }
}

/// Measured audio band levels supplied by the caller for `behavior.audio` baking.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundLevelData {
    pub rate: f64,
    #[serde(default)]
    pub all: Vec<f64>,
    #[serde(default)]
    pub low: Vec<f64>,
    #[serde(default)]
    pub mid: Vec<f64>,
    #[serde(default)]
    pub high: Vec<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hits: Option<SoundBandHits>,
}

impl SoundLevelData {
    pub fn band(&self, band: kino_schema::AudioBand) -> &[f64] {
        match band {
            kino_schema::AudioBand::All => &self.all,
            kino_schema::AudioBand::Low => &self.low,
            kino_schema::AudioBand::Mid => &self.mid,
            kino_schema::AudioBand::High => &self.high,
        }
    }
}

const FOLLOW_RATE: f64 = 60.0;
const LEVEL_RATE: f64 = 30.0;
/// Default anticipation lead in project frames when `behavior.audio.hits` is enabled
/// without an explicit `lead` override, so motion leans into each transient (-2..0 frames)
/// instead of reacting behind the beat.
pub const DRIVE_DEFAULT_HIT_LEAD: u32 = 2;
/// Default envelope release length in project frames.
pub const DRIVE_DEFAULT_RELEASE: u32 = 6;
const MAX_DRIVE_FRAMES: u32 = 60;
const BAND_STRONG_SHARE: f64 = 0.04;
const BAND_HIT_FLOOR: f64 = 0.12;

fn audio_drives_envelope(audio: &kino_schema::AudioBehavior) -> bool {
    audio.hits.unwrap_or(false)
        || audio.lead.is_some()
        || audio.attack.is_some()
        || audio.release.is_some()
}

/// Fallback onset-hit extraction matching `kino_audio::analyze::hits_of` when a caller supplies
/// raw band levels without precomputed `hits`.
fn band_hits_from_levels(levels: &[f64]) -> Vec<f64> {
    if levels.is_empty() {
        return Vec::new();
    }
    let mut rises = Vec::with_capacity(levels.len());
    rises.push(0.0);
    for i in 1..levels.len() {
        rises.push((levels[i] - levels[i - 1]).max(0.0));
    }
    let mut positive: Vec<f64> = rises.iter().copied().filter(|&r| r > 0.0).collect();
    positive.sort_by(|a, b| b.total_cmp(a));
    let take_count = ((rises.len() as f64 * BAND_STRONG_SHARE).ceil() as usize).max(1);
    let top = &positive[..positive.len().min(take_count)];
    let strong = if top.is_empty() {
        0.0
    } else {
        top.iter().sum::<f64>() / top.len() as f64
    };
    rises
        .into_iter()
        .map(|rise| {
            let hit = if strong > 0.0 {
                (rise / strong).min(1.0)
            } else {
                0.0
            };
            if hit >= BAND_HIT_FLOOR {
                round3(hit)
            } else {
                0.0
            }
        })
        .collect()
}

/// Driven hit envelope in `0.0..=1.0` at `seconds`.
///
/// Each impulse in `signal` (sampled at `rate` Hz) begins rising `lead_frames` before its
/// timestamp, eases in quadratically over `attack_frames` (peaking at `t_hit - lead + attack`),
/// and eases out quadratically over `release_frames`. Overlapping peaks keep the maximum.
pub fn drive_envelope(
    signal: &[f64],
    rate: f64,
    seconds: f64,
    lead_frames: u32,
    attack_frames: u32,
    release_frames: u32,
    fps: f64,
) -> f64 {
    if signal.is_empty() || !rate.is_finite() || rate <= 0.0 || !seconds.is_finite() {
        return 0.0;
    }
    let frame = 1.0
        / if fps.is_finite() && fps > 0.0 {
            fps
        } else {
            30.0
        };
    let early = f64::from(lead_frames.min(MAX_DRIVE_FRAMES)) * frame;
    let rise = f64::from(attack_frames.min(MAX_DRIVE_FRAMES)) * frame;
    let fall = f64::from(release_frames.clamp(1, MAX_DRIVE_FRAMES)) * frame;
    let first_f = ((seconds + early - rise - fall) * rate - 1e-9).ceil();
    let last_f = ((seconds + early) * rate + 1e-9).floor();
    if last_f < 0.0 {
        return 0.0;
    }
    let first = first_f.max(0.0) as usize;
    let last = (last_f as usize).min(signal.len() - 1);
    if first > last {
        return 0.0;
    }
    let mut level = 0.0_f64;
    for (index, &value) in signal.iter().enumerate().take(last + 1).skip(first) {
        if !value.is_finite() || value <= level {
            continue;
        }
        let since = seconds - (index as f64 / rate - early);
        let shape = if since < -1e-9 {
            0.0
        } else if rise > 0.0 && since < rise {
            let u = (since.max(0.0) / rise).clamp(0.0, 1.0);
            u * u
        } else if since - rise < fall {
            let u = ((since - rise).max(0.0) / fall).clamp(0.0, 1.0);
            (1.0 - u) * (1.0 - u)
        } else {
            0.0
        };
        let shaped = value * shape;
        if shaped > level {
            level = shaped;
        }
    }
    level
}

fn sample_grid(duration: f64, rate: f64) -> (f64, usize) {
    let fitted = rate.min((MAX_TRACK_VALUES - 1) as f64 / duration.max(1e-9));
    let count = ((duration * fitted + 1e-9).floor() as usize) + 2;
    (fitted, count)
}

fn layer_numeric_prop(layer: &Layer, prop: &str) -> Option<f64> {
    match prop {
        "x" => Some(layer.x),
        "y" => Some(layer.y),
        "width" => Some(layer.width),
        "height" => Some(layer.height),
        "rotation" => Some(layer.rotation),
        "scaleX" => Some(layer.scale_x),
        "scaleY" => Some(layer.scale_y),
        "skewX" => Some(layer.skew_x),
        "opacity" => Some(layer.opacity),
        "blur" => Some(layer.blur),
        "radius" => Some(layer.radius),
        "strokeWidth" => Some(layer.stroke_width),
        "volume" => Some(layer.volume),
        _ => None,
    }
}

/// The sound layers (ids or names) the document's `behavior.audio` links follow.
pub fn layers_followed_by_ear(document: &Document) -> HashSet<String> {
    let mut out = HashSet::new();
    for layer in document.scenes.iter().flat_map(|scene| &scene.layers) {
        for entry in animation_tree_entries(&layer.animations, false, true).unwrap_or_default() {
            let behavior = match &entry.stored {
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => &t.behavior,
                Animation::Effect(effect) => &effect.behavior,
                _ => continue,
            };
            if let Some(audio) = behavior.as_ref().and_then(|b| b.audio.as_ref()) {
                out.insert(audio.layer.clone());
            }
        }
    }
    out
}

/// Bake `behavior.follow` tracks and `behavior.audio` levels across `document`.
pub fn refresh_behavior_links(
    document: &mut Document,
    sound_levels: Option<&HashMap<String, SoundLevelData>>,
) -> Result<(), OpsError> {
    let project_fps = document
        .fps
        .unwrap_or(kino_schema::FrameRate::DEFAULT_PROJECT)
        .as_f64();
    for scene in &mut document.scenes {
        let mut linked_layer_indices = Vec::new();
        for (idx, layer) in scene.layers.iter().enumerate() {
            let entries =
                animation_tree_entries(&layer.animations, false, true).unwrap_or_default();
            let has_link = entries.iter().any(|e| match &e.stored {
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t
                    .behavior
                    .as_ref()
                    .is_some_and(|b| b.follow.is_some() || b.audio.is_some()),
                Animation::Effect(eff) => eff
                    .behavior
                    .as_ref()
                    .is_some_and(|b| b.follow.is_some() || b.audio.is_some()),
                _ => false,
            });
            if has_link {
                linked_layer_indices.push(idx);
            }
        }
        if linked_layer_indices.is_empty() {
            continue;
        }

        let mut done: HashSet<usize> = HashSet::new();
        let mut visiting: HashSet<usize> = HashSet::new();

        fn refresh_idx(
            scene: &mut Scene,
            idx: usize,
            linked: &HashSet<usize>,
            done: &mut HashSet<usize>,
            visiting: &mut HashSet<usize>,
            sound_levels: Option<&HashMap<String, SoundLevelData>>,
            project_fps: f64,
        ) -> Result<(), OpsError> {
            if done.contains(&idx) || !linked.contains(&idx) {
                return Ok(());
            }
            if !visiting.insert(idx) {
                return Err(OpsError::Operation(format!(
                    "behavior.follow: \"{}\" follows itself through a loop of leaders",
                    scene.layers[idx].name
                )));
            }

            let layer_snapshot = scene.layers[idx].clone();
            let mut updated_anims = layer_snapshot.animations.clone();

            for anim in &mut updated_anims {
                let (start, duration, to_keys, behavior_opt) = match anim {
                    Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => (
                        t.start,
                        t.duration,
                        t.to.iter()
                            .filter(|(_, v)| v.as_f64().is_some())
                            .map(|(k, _)| k.clone())
                            .collect::<Vec<_>>(),
                        t.behavior.as_mut(),
                    ),
                    Animation::Effect(e) => (e.start, e.duration, Vec::new(), e.behavior.as_mut()),
                    _ => continue,
                };
                let Some(behavior) = behavior_opt else {
                    continue;
                };
                if let Some(ref mut follow) = behavior.follow {
                    let leader_idx = scene
                        .layers
                        .iter()
                        .position(|l| l.id == follow.layer)
                        .or_else(|| scene.layers.iter().position(|l| l.name == follow.layer));
                    match leader_idx {
                        None => {
                            if follow.track.is_none() {
                                return Err(OpsError::Operation(format!(
                                    "behavior.follow.layer \"{}\" is not a layer of this scene",
                                    follow.layer
                                )));
                            }
                        }
                        Some(li) => {
                            if li == idx {
                                return Err(OpsError::Operation(
                                    "behavior.follow.layer can't be the layer itself".to_string(),
                                ));
                            }
                            refresh_idx(
                                scene,
                                li,
                                linked,
                                done,
                                visiting,
                                sound_levels,
                                project_fps,
                            )?;
                            let leader = &scene.layers[li];
                            follow.layer = leader.id.clone();
                            let mut props: Vec<String> = Vec::new();
                            if let Some(ref p) = follow.property {
                                props.push(p.clone());
                            } else {
                                props.extend(to_keys.clone());
                            }
                            for p in &props {
                                if layer_numeric_prop(leader, p).is_none() {
                                    return Err(OpsError::Operation(format!(
                                        "behavior.follow: \"{}\" has no number {p}",
                                        leader.name
                                    )));
                                }
                            }
                            let dur = duration.max(0.0);
                            let lag = follow.lag.unwrap_or(0.0);
                            let (rate, count) = sample_grid(dur, FOLLOW_RATE);
                            let mut values_map = Map::new();
                            for p in &props {
                                let base = layer_numeric_prop(leader, p).unwrap_or(0.0);
                                let mut samples = Vec::with_capacity(count);
                                let ctx = EvalContext::default();
                                for i in 0..count {
                                    let t = (start - lag + (i as f64 / rate).min(dur)).max(0.0);
                                    let cur = evaluate_layer(leader, t, &ctx)
                                        .ok()
                                        .and_then(|ev| layer_numeric_prop(&ev, p))
                                        .unwrap_or(base);
                                    samples.push(Value::from(round3(cur - base)));
                                }
                                values_map.insert(p.clone(), Value::Array(samples));
                            }
                            follow.track = Some(serde_json::json!({
                                "rate": rate,
                                "values": Value::Object(values_map),
                            }));
                        }
                    }
                }
                if let Some(ref mut audio) = behavior.audio {
                    let sound_layer = scene
                        .layers
                        .iter()
                        .find(|l| l.id == audio.layer)
                        .or_else(|| scene.layers.iter().find(|l| l.name == audio.layer));
                    if let Some(sound) = sound_layer {
                        if !matches!(sound.layer_type, LayerType::Audio | LayerType::Video)
                            || sound.src.is_empty()
                        {
                            return Err(OpsError::Operation(format!(
                                "behavior.audio.layer \"{}\" is a {} layer; name an audio or video layer with sound",
                                sound.name,
                                sound.layer_type.as_str()
                            )));
                        }
                        if let Some(file) = sound_levels.and_then(|m| m.get(&sound.src)) {
                            audio.layer = sound.id.clone();
                            let band = audio.band.unwrap_or_default();
                            let use_hits = audio.hits.unwrap_or(false);
                            let derived_hits = (use_hits && file.hits.is_none())
                                .then(|| band_hits_from_levels(file.band(band)));
                            let band_slice: &[f64] = if use_hits {
                                if let Some(ref hits) = file.hits {
                                    hits.band(band)
                                } else {
                                    derived_hits.as_deref().unwrap_or(&[])
                                }
                            } else {
                                file.band(band)
                            };
                            let shaped = audio_drives_envelope(audio);
                            let lead = audio
                                .lead
                                .unwrap_or(if use_hits { DRIVE_DEFAULT_HIT_LEAD } else { 0 })
                                .min(MAX_DRIVE_FRAMES);
                            let attack = audio.attack.unwrap_or(lead).min(MAX_DRIVE_FRAMES);
                            let release = audio
                                .release
                                .unwrap_or(DRIVE_DEFAULT_RELEASE)
                                .clamp(1, MAX_DRIVE_FRAMES);
                            let range = media_playback_range(sound, scene.duration);
                            let dur = duration.max(0.0);
                            let sample_rate = if shaped {
                                LEVEL_RATE.max(project_fps.clamp(1.0, 120.0))
                            } else {
                                LEVEL_RATE
                            };
                            let (rate, count) = sample_grid(dur, sample_rate);
                            let mut vals = Vec::with_capacity(count);
                            for i in 0..count {
                                let t = start + (i as f64 / rate).min(dur);
                                let in_range = range.is_some_and(|r| t >= r.start && t <= r.end);
                                if !in_range {
                                    vals.push(Value::from(0.0));
                                    continue;
                                }
                                let sec = media_sound_time(sound, t).max(0.0);
                                if shaped {
                                    let driven = drive_envelope(
                                        band_slice,
                                        file.rate,
                                        sec,
                                        lead,
                                        attack,
                                        release,
                                        project_fps,
                                    );
                                    vals.push(Value::from(round3(driven)));
                                    continue;
                                }
                                let at = sec * file.rate;
                                let fi = at.floor() as usize;
                                let a = band_slice.get(fi).copied().unwrap_or(0.0);
                                let b = band_slice.get(fi + 1).copied().unwrap_or(a);
                                vals.push(Value::from(round3(a + (b - a) * (at - fi as f64))));
                            }
                            audio.levels = Some(if shaped {
                                serde_json::json!({
                                    "rate": rate,
                                    "values": vals,
                                    "shaped": true,
                                })
                            } else {
                                serde_json::json!({
                                    "rate": rate,
                                    "values": vals,
                                })
                            });
                        } else if audio.levels.is_none() {
                            return Err(OpsError::Operation(format!(
                                "behavior.audio: the sound of \"{}\" has not been measured; send this edit through kino's edit tool, which measures it",
                                sound.name
                            )));
                        }
                    } else if audio.levels.is_none() {
                        return Err(OpsError::Operation(format!(
                            "behavior.audio.layer \"{}\" is not a layer of this scene",
                            audio.layer
                        )));
                    }
                }
            }

            scene.layers[idx].animations = updated_anims;
            visiting.remove(&idx);
            done.insert(idx);
            Ok(())
        }

        let linked_set: HashSet<usize> = linked_layer_indices.iter().copied().collect();
        for idx in linked_layer_indices {
            refresh_idx(
                scene,
                idx,
                &linked_set,
                &mut done,
                &mut visiting,
                sound_levels,
                project_fps,
            )?;
        }
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Color filter
// ---------------------------------------------------------------------------

const FILTER_PREFIX: &str = "Filter ";

fn color_filter_recipe(name: &str) -> Option<Vec<(&'static str, Value)>> {
    match name {
        "warm" => Some(vec![
            (
                "white-balance",
                serde_json::json!({ "temperature": 22.0, "tint": 3.0 }),
            ),
            ("hue-saturation", serde_json::json!({ "saturation": 1.08 })),
        ]),
        "cool" => Some(vec![
            (
                "white-balance",
                serde_json::json!({ "temperature": -20.0, "tint": -2.0 }),
            ),
            ("hue-saturation", serde_json::json!({ "saturation": 0.95 })),
        ]),
        "film" => Some(vec![
            (
                "color-wheels",
                serde_json::json!({ "lift": 0.035, "liftBlue": 0.02, "gain": 0.97, "gainRed": 0.03, "gainBlue": -0.03 }),
            ),
            ("hue-saturation", serde_json::json!({ "saturation": 0.88 })),
        ]),
        "teal-orange" => Some(vec![
            (
                "color-wheels",
                serde_json::json!({ "liftRed": -0.04, "liftGreen": 0.01, "liftBlue": 0.06, "gainRed": 0.08, "gainGreen": 0.02, "gainBlue": -0.1 }),
            ),
            ("hue-saturation", serde_json::json!({ "saturation": 1.15 })),
        ]),
        "faded" => Some(vec![
            (
                "color-wheels",
                serde_json::json!({ "lift": 0.07, "gain": 0.94 }),
            ),
            ("hue-saturation", serde_json::json!({ "saturation": 0.75 })),
        ]),
        "vivid" => Some(vec![
            ("hue-saturation", serde_json::json!({ "saturation": 1.3 })),
            (
                "curves",
                serde_json::json!({ "master": [[0.0, 0.0], [0.25, 0.21], [0.75, 0.8], [1.0, 1.0]] }),
            ),
        ]),
        "mono" => Some(vec![
            ("hue-saturation", serde_json::json!({ "saturation": 0.0 })),
            (
                "curves",
                serde_json::json!({ "master": [[0.0, 0.0], [0.25, 0.19], [0.75, 0.83], [1.0, 1.0]] }),
            ),
        ]),
        "bleach-bypass" => Some(vec![
            ("hue-saturation", serde_json::json!({ "saturation": 0.45 })),
            (
                "curves",
                serde_json::json!({ "master": [[0.0, 0.0], [0.25, 0.16], [0.75, 0.87], [1.0, 1.0]] }),
            ),
        ]),
        "none" => Some(Vec::new()),
        _ => None,
    }
}

fn scale_filter_params(effect: &str, params: &Value, strength: f64) -> Value {
    if (strength - 1.0).abs() < 1e-12 {
        return params.clone();
    }
    let neutral = effect_defaults(effect, true).unwrap_or_default();
    let Some(obj) = params.as_object() else {
        return params.clone();
    };
    let mut out = Map::new();
    for (k, v) in obj {
        if let Some(arr) = v.as_array() {
            let scaled_pts: Vec<Value> = arr
                .iter()
                .map(|pt| {
                    if let Some(pair) = pt.as_array()
                        && pair.len() == 2
                    {
                        let inp = pair[0].as_f64().unwrap_or(0.0);
                        let outp = pair[1].as_f64().unwrap_or(inp);
                        return serde_json::json!([inp, round4(inp + (outp - inp) * strength)]);
                    }
                    pt.clone()
                })
                .collect();
            out.insert(k.clone(), Value::Array(scaled_pts));
        } else if let Some(num) = v.as_f64() {
            let base = neutral.get(k).and_then(Value::as_f64).unwrap_or(0.0);
            out.insert(
                k.clone(),
                Value::from(round4(base + (num - base) * strength)),
            );
        } else {
            out.insert(k.clone(), v.clone());
        }
    }
    Value::Object(out)
}

/// Expand `color_filter` into ordinary `delete_animation` / `add_animation` / `rename_animation` steps.
pub fn color_filter_steps(
    document: &Document,
    op: &Map<String, Value>,
) -> Result<Vec<Value>, OpsError> {
    let filter_name = op.get("filter").and_then(Value::as_str).unwrap_or("");
    let recipe = color_filter_recipe(filter_name).ok_or_else(|| {
        OpsError::Operation(format!(
            "color_filter: filter is one of warm, cool, film, teal-orange, faded, vivid, mono, bleach-bypass, none, not {:?}.",
            op.get("filter")
        ))
    })?;
    let strength = op.get("strength").and_then(Value::as_f64).unwrap_or(1.0);
    if !strength.is_finite() || strength <= 0.0 || strength > 1.0 {
        return Err(OpsError::Operation(
            "color_filter: strength is 0 to 1 (1 is the filter as written).".to_string(),
        ));
    }
    let scene_id = op.get("sceneId").and_then(Value::as_str).unwrap_or("");
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| {
            OpsError::Operation(format!("color_filter: scene {scene_id} was not found."))
        })?;

    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    if let Some(arr) = op.get("layerIds").and_then(Value::as_array) {
        for v in arr {
            if let Some(s) = v.as_str()
                && seen.insert(s.to_string())
            {
                ids.push(s.to_string());
            }
        }
    }
    if let Some(lid) = op.get("layerId").and_then(Value::as_str)
        && seen.insert(lid.to_string())
    {
        ids.push(lid.to_string());
    }
    if ids.is_empty() {
        return Err(OpsError::Operation(
            "color_filter: give layer or layers: the footage, picture or group to filter."
                .to_string(),
        ));
    }

    let mut steps = Vec::new();
    for layer_id in ids {
        let layer = scene
            .layers
            .iter()
            .find(|l| l.id == layer_id)
            .ok_or_else(|| {
                OpsError::Operation(format!(
                    "color_filter: layer {layer_id} is not in this scene."
                ))
            })?;
        if layer.layer_type == LayerType::Audio {
            return Err(OpsError::Operation(format!(
                "color_filter: \"{}\" is an audio layer; a filter goes on a picture.",
                layer.name
            )));
        }
        for anim in &layer.animations {
            if anim.name().starts_with(FILTER_PREFIX) {
                steps.push(serde_json::json!({
                    "type": "delete_animation",
                    "sceneId": scene.id,
                    "layerId": layer_id,
                    "animationId": anim.id(),
                }));
            }
        }
        for (number, (effect, params)) in recipe.iter().enumerate() {
            let short = &Uuid::new_v4().to_string()[..8];
            let anim_id = format!("{layer_id}-filter-{filter_name}-{number}-{short}");
            let label = if number == 0 {
                format!("{FILTER_PREFIX}{filter_name}")
            } else {
                format!("{FILTER_PREFIX}{filter_name} {}", number + 1)
            };
            steps.push(serde_json::json!({
                "type": "add_animation",
                "sceneId": scene.id,
                "layerId": layer_id,
                "id": anim_id,
                "effect": effect,
                "parameters": scale_filter_params(effect, params, strength),
            }));
            steps.push(serde_json::json!({
                "type": "rename_animation",
                "sceneId": scene.id,
                "layerId": layer_id,
                "animationId": anim_id,
                "name": label,
            }));
        }
    }
    Ok(steps)
}

// ---------------------------------------------------------------------------
// Cutout timing & deleted moves
// ---------------------------------------------------------------------------

fn play_changed(before: &Layer, after: &Layer) -> bool {
    before.media_start != after.media_start
        || before.media_duration != after.media_duration
        || before.media_offset != after.media_offset
        || before.media_speed != after.media_speed
        || before.media_reverse != after.media_reverse
        || before.media_freeze != after.media_freeze
        || before.media_source_duration != after.media_source_duration
        || before.media_frame_rate != after.media_frame_rate
        || before.playback_windows != after.playback_windows
}

/// The playback window a cut-out's outline or line art needs to show only while its clip shows.
pub fn clip_show_window(clip: &Layer, scene_duration: f64) -> Option<PlaybackWindow> {
    let media = clip.layer_type == LayerType::Video
        || (clip.layer_type == LayerType::Image && clip.media_duration > 0.0);
    if !media {
        return None;
    }
    let vis = match clip.media_freeze {
        kino_schema::MediaFreeze::First => kino_schema::ComponentVisibility::Before,
        kino_schema::MediaFreeze::Last => kino_schema::ComponentVisibility::After,
        kino_schema::MediaFreeze::None => kino_schema::ComponentVisibility::During,
        kino_schema::MediaFreeze::Both => return None,
    };
    let start = clip.media_start.max(0.0);
    let len = kino_anim::effective_media_duration(clip);
    let end = if len.is_finite() {
        start + len
    } else {
        scene_duration.max(start)
    };
    Some(PlaybackWindow {
        start: round3(start),
        end: round3(end),
        visibility: vis,
        hold: false,
    })
}

/// Keep cutout layers synchronized when their source clip is retimed.
pub fn follow_clip_timing(scene: &mut Scene, before: &Layer, after: &Layer) {
    if !matches!(after.layer_type, LayerType::Video | LayerType::Image)
        || !play_changed(before, after)
    {
        return;
    }
    let scene_duration = scene.duration;
    let after_id = after.id.clone();
    for layer in &mut scene.layers {
        let of = |key: &str| layer.extra.get(key).and_then(Value::as_str) == Some(&after_id);
        if !(of("cutoutOf") || of("backgroundOf")) || layer.id == after_id {
            continue;
        }
        if layer.layer_type == LayerType::Path {
            let mut next_anims = Vec::with_capacity(layer.animations.len());
            for anim in &layer.animations {
                if matches!(anim, Animation::In(_) | Animation::Out(_))
                    && anim.id().contains(".lost-fade-")
                {
                    let mut c = anim.clone();
                    if let Some(ns) = media_scene_time(after, media_sound_time(before, c.start())) {
                        match &mut c {
                            Animation::In(t) | Animation::Out(t) => t.start = round3(ns),
                            _ => {}
                        }
                    }
                    next_anims.push(c);
                    continue;
                }
                if let Animation::Custom(t) = anim
                    && t.from.get("path").and_then(Value::as_str).is_some()
                {
                    let times_and_paths: Vec<(f64, String)> = if let Some(ref keys) = t.keys {
                        keys.iter()
                            .filter_map(|k| {
                                k.value
                                    .get("path")
                                    .and_then(Value::as_str)
                                    .map(|p| (t.start + k.t * t.duration, p.to_string()))
                            })
                            .collect()
                    } else {
                        let mut v = Vec::new();
                        if let Some(p) = t.from.get("path").and_then(Value::as_str) {
                            v.push((t.start, p.to_string()));
                        }
                        if let Some(p) = t.to.get("path").and_then(Value::as_str) {
                            v.push((t.start + t.duration, p.to_string()));
                        }
                        v
                    };
                    let mut moved: Vec<(f64, String)> = Vec::new();
                    for (time, path) in times_and_paths {
                        if let Some(nt) = media_scene_time(after, media_sound_time(before, time)) {
                            let r = round3(nt);
                            if moved.last().is_none_or(|(prev, _)| r > *prev) {
                                moved.push((r, path));
                            }
                        }
                    }
                    if !moved.is_empty() {
                        let start = moved[0].0;
                        let duration = (moved.last().unwrap().0 - start).max(0.001);
                        let mut nt = t.clone();
                        nt.start = start;
                        nt.duration = duration;
                        nt.from
                            .insert("path".to_string(), Value::String(moved[0].1.clone()));
                        nt.to.insert(
                            "path".to_string(),
                            Value::String(moved.last().unwrap().1.clone()),
                        );
                        nt.keys = if moved.len() > 2 {
                            Some(
                                moved
                                    .iter()
                                    .map(|(tm, p)| {
                                        let mut m = BTreeMap::new();
                                        m.insert("path".to_string(), Value::String(p.clone()));
                                        AnimationKey {
                                            t: ((tm - start) / duration).min(1.0),
                                            value: m,
                                            ease: None,
                                        }
                                    })
                                    .collect(),
                            )
                        } else {
                            None
                        };
                        next_anims.push(Animation::Custom(nt));
                    }
                    continue;
                }
                next_anims.push(anim.clone());
            }
            layer.animations = next_anims;
            let old_win = clip_show_window(before, scene_duration);
            let new_win = clip_show_window(after, scene_duration);
            if old_win.is_some() || new_win.is_some() {
                layer
                    .playback_windows
                    .retain(|w| old_win.as_ref().is_none_or(|o| o != w));
                if let Some(nw) = new_win {
                    layer.playback_windows.push(nw);
                }
            }
            continue;
        }

        // Media copy with identical prior timing inherits the new timing.
        let same_timing = layer.media_start == before.media_start
            && layer.media_duration == before.media_duration
            && layer.media_offset == before.media_offset
            && layer.media_speed == before.media_speed
            && layer.media_reverse == before.media_reverse
            && layer.media_freeze == before.media_freeze
            && layer.playback_windows == before.playback_windows;
        if same_timing {
            layer.media_start = after.media_start;
            layer.media_duration = after.media_duration;
            layer.media_offset = after.media_offset;
            layer.media_speed = after.media_speed;
            layer.media_reverse = after.media_reverse;
            layer.media_freeze = after.media_freeze;
            layer.playback_windows = after.playback_windows.clone();
        }
    }
}

/// Remove leftover show/hide steps of deleted moves.
pub fn settle_deleted_moves(scene: &mut Scene, gone: &[Layer]) {
    let ids: HashSet<&str> = gone
        .iter()
        .filter_map(|l| l.move_ref.as_ref().map(|m| m.instance.as_str()))
        .collect();
    for id in ids {
        if scene
            .layers
            .iter()
            .any(|l| l.move_ref.as_ref().map(|m| m.instance.as_str()) == Some(id))
        {
            continue;
        }
        let prefix = format!("{id}.");
        for layer in &mut scene.layers {
            layer.animations.retain(|a| {
                !(matches!(a, Animation::Show(_) | Animation::Hide(_))
                    && a.id().starts_with(&prefix))
            });
        }
        let still_has_anims = scene
            .layers
            .iter()
            .any(|l| l.animations.iter().any(|a| a.id().starts_with(&prefix)));
        if !still_has_anims && let Some(ref mut moves) = scene.moves {
            moves.retain(|m| m.id != id);
        }
    }
}

// ---------------------------------------------------------------------------
// Poses & Doodles
// ---------------------------------------------------------------------------

const POSE_RATE: f64 = 12.0;
const MAX_POSES: usize = 24;

/// Apply or remove `poses` on a path layer.
pub fn apply_poses(layer: &mut Layer, given: &Value) -> Result<(), OpsError> {
    let anim_id = format!("{}-poses", layer.id);
    if given.is_null() || given == &Value::Bool(false) {
        layer.animations.retain(|a| a.id() != anim_id);
        return Ok(());
    }
    if layer.layer_type != LayerType::Path {
        return Err(OpsError::Operation(format!(
            "poses draw a path layer; \"{}\" is a {}.",
            layer.name,
            layer.layer_type.as_str()
        )));
    }
    let obj = if let Some(arr) = given.as_array() {
        let mut m = Map::new();
        m.insert("paths".to_string(), Value::Array(arr.clone()));
        m
    } else if let Some(m) = given.as_object() {
        m.clone()
    } else {
        return Err(OpsError::Operation(
            "poses is a list of 2 or more path data strings, or {paths, every, loop, start}."
                .to_string(),
        ));
    };

    for k in obj.keys() {
        if !matches!(k.as_str(), "paths" | "every" | "loop" | "start") {
            return Err(OpsError::Operation(format!(
                "poses has no {k}; it takes paths, every, loop, start."
            )));
        }
    }
    let every = match obj.get("every") {
        None => 0.25,
        Some(v) => v
            .as_f64()
            .filter(|n| n.is_finite() && (0.01..=10.0).contains(n))
            .ok_or_else(|| {
                OpsError::Operation("poses every is seconds from 0.01 to 10.".to_string())
            })?,
    };
    let start = match obj.get("start") {
        None => 0.0,
        Some(v) => v
            .as_f64()
            .filter(|n| n.is_finite() && (0.0..=3600.0).contains(n))
            .ok_or_else(|| {
                OpsError::Operation("poses start is seconds from 0 to 3600.".to_string())
            })?,
    };
    let loop_mode: Option<LoopMode> = match obj.get("loop") {
        None | Some(Value::Bool(true)) => Some(LoopMode::Cycle),
        Some(Value::Bool(false)) => None,
        Some(Value::String(s)) if s == "pingpong" => Some(LoopMode::Pingpong),
        _ => {
            return Err(OpsError::Operation(
                "poses loop is true (A, B, A, B...), \"pingpong\" (A, B, C, B, A...) or false (once)."
                    .to_string(),
            ));
        }
    };
    let paths_arr = obj
        .get("paths")
        .and_then(Value::as_array)
        .filter(|a| a.len() >= 2 && a.len() <= MAX_POSES)
        .ok_or_else(|| {
            OpsError::Operation(format!(
                "poses paths is a list of 2 to {MAX_POSES} path data strings, one a pose."
            ))
        })?;
    let mut paths: Vec<String> = Vec::with_capacity(paths_arr.len());
    for (idx, p) in paths_arr.iter().enumerate() {
        let s = p.as_str().filter(|s| !s.trim().is_empty()).ok_or_else(|| {
            OpsError::Operation(format!(
                "poses paths is a list of 2 to {MAX_POSES} path data strings, one a pose."
            ))
        })?;
        parse_path(s).map_err(|e| OpsError::Operation(format!("poses paths[{idx}]: {e}")))?;
        if idx > 0 {
            interpolate_path(&paths[idx - 1], s, 0.5).map_err(|e| {
                OpsError::Operation(format!(
                    "poses paths[{}] and [{idx}] can't morph: {e}",
                    idx - 1
                ))
            })?;
        }
        paths.push(s.to_string());
    }
    if loop_mode == Some(LoopMode::Cycle) {
        interpolate_path(paths.last().unwrap(), &paths[0], 0.5).map_err(|e| {
            OpsError::Operation(format!(
                "poses loop goes from the last pose back to the first, which can't morph: {e}"
            ))
        })?;
    }

    let rate = layer.frame_rate.filter(|r| *r > 0.0).unwrap_or(POSE_RATE);
    let step = ((every * rate).round().max(1.0)) / rate;
    let begin = (start * rate).round() / rate;
    let mut order = paths.clone();
    if loop_mode == Some(LoopMode::Cycle) {
        order.push(paths[0].clone());
    }
    let duration = step * (order.len() - 1) as f64;

    let mut from = BTreeMap::new();
    from.insert("path".to_string(), Value::String(order[0].clone()));
    let mut to = BTreeMap::new();
    to.insert(
        "path".to_string(),
        Value::String(order.last().unwrap().clone()),
    );
    let keys = if order.len() > 2 {
        Some(
            order
                .iter()
                .enumerate()
                .map(|(i, p)| {
                    let mut m = BTreeMap::new();
                    m.insert("path".to_string(), Value::String(p.clone()));
                    AnimationKey {
                        t: i as f64 / (order.len() - 1) as f64,
                        value: m,
                        ease: None,
                    }
                })
                .collect(),
        )
    } else {
        None
    };

    let anim = Animation::Custom(TimedAnimation {
        id: anim_id.clone(),
        name: "Poses".to_string(),
        start: begin,
        duration,
        easing: EasingSpec::Named("linear".to_string()),
        intensity: None,
        from,
        to,
        unit: None,
        stagger: None,
        delays: None,
        order: None,
        order_seed: None,
        scatter: None,
        range: None,
        smoothing: None,
        smoothing_intensity: None,
        text_anchor: None,
        text_clip: None,
        anchor: None,
        motion_path: None,
        enabled: None,
        shadow_channels: None,
        from_current: None,
        preset: None,
        discrete: None,
        keys,
        behavior: loop_mode.map(|mode| BehaviorSpec {
            loop_mode: Some(LoopBehavior { mode }),
            ..Default::default()
        }),
        fill: None,
        extra: BTreeMap::new(),
    });

    layer.animations.retain(|a| a.id() != anim_id);
    layer.frame_rate = Some(rate);
    layer.path = paths[0].clone();
    layer.animations.push(anim);
    Ok(())
}

/// True when `animation` draws a stroke (trimEnd/trimStart).
pub fn draws_stroke(anim: &Animation) -> bool {
    match anim {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            t.from.contains_key("trimEnd")
                || t.to.contains_key("trimEnd")
                || t.from.contains_key("trimStart")
                || t.to.contains_key("trimStart")
        }
        _ => false,
    }
}

const DOODLE_KINDS: &[&str] = &[
    "circle",
    "underline",
    "double-underline",
    "arrow",
    "cross",
    "check",
    "star",
    "sparkle",
    "bracket",
    "frame",
    "scribble",
    "spiral",
    "burst",
];

/// A point on a ring round the middle of a doodle's box: `turn` in half turns from the right,
/// `reach` as a share of the box.
fn on_ring(turn: f64, reach: f64) -> (f64, f64) {
    let angle = turn * std::f64::consts::PI;
    (0.5 + reach * angle.cos(), 0.5 + reach * angle.sin())
}

fn doodle_default_size(kind: &str) -> (f64, f64) {
    match kind {
        "underline" => (360.0, 40.0),
        "double-underline" => (360.0, 60.0),
        "arrow" => (240.0, 150.0),
        "bracket" => (360.0, 160.0),
        "frame" => (360.0, 200.0),
        "circle" => (360.0, 220.0),
        "scribble" => (360.0, 120.0),
        _ => (240.0, 240.0),
    }
}

/// How far a doodle's `seed` moves its points, as a share of the box.
const DOODLE_WOBBLE: f64 = 0.02;

/// A doodle's path in a box. `seed` 0 is the even shape; any other number moves its points a
/// little, the same way each time.
fn build_doodle_path(kind: &str, seed: u32, width: f64, height: f64) -> String {
    let w = width.max(1.0);
    let h = height.max(1.0);
    // `round`: one bent line through the points, where the others run straight between them.
    let contour = |even: &[(f64, f64)], round: bool| -> Contour {
        let off = |x: f64, y: f64, turn: f64| match seed {
            0 => 0.0,
            seed if round => {
                (x * 5.0 + y * 4.0 + turn + f64::from(seed) * 2.4).sin() * DOODLE_WOBBLE
            }
            seed => (x * 12.9 + y * 78.2 + turn + f64::from(seed) * 2.4).sin() * DOODLE_WOBBLE,
        };
        let moved = |&(x, y): &(f64, f64)| (x + off(x, y, 0.0), y + off(x, y, 1.7));
        let pts: Vec<(f64, f64)> = even.iter().map(moved).collect();
        let start = [pts[0].0 * w, pts[0].1 * h];
        let mut segs = Vec::new();
        let at = |i: usize| kino_geom::Point::new(pts[i].0 * w, pts[i].1 * h);
        // From `p`, a sixth of the way that leads from `behind` to `ahead`.
        let toward = |p: kino_geom::Point, behind: kino_geom::Point, ahead: kino_geom::Point| {
            let (x, y) = (ahead.x - behind.x, ahead.y - behind.y);
            kino_geom::Point::new(p.x + x / 6.0, p.y + y / 6.0)
        };
        let last = pts.len() - 1;
        for i in 0..last {
            let (p0, p1) = (at(i), at(i + 1));
            let (c1, c2) = if round {
                let (before, after) = (at(i.saturating_sub(1)), at((i + 2).min(last)));
                (toward(p0, before, p1), toward(p1, after, p0))
            } else {
                (p0.lerp(p1, 1.0 / 3.0), p0.lerp(p1, 2.0 / 3.0))
            };
            segs.push(CubicSegment {
                c1: [c1.x, c1.y],
                c2: [c2.x, c2.y],
                end: [p1.x, p1.y],
            });
        }
        Contour {
            start,
            segments: segs,
            closed: false,
        }
    };

    let line_contour = |even: &[(f64, f64)]| contour(even, false);
    let round_contour = |even: &[(f64, f64)]| contour(even, true);

    let contours = match kind {
        "underline" => vec![round_contour(&[(0.02, 0.55), (0.5, 0.45), (0.98, 0.55)])],
        "double-underline" => vec![
            round_contour(&[(0.02, 0.3), (0.5, 0.25), (0.98, 0.3)]),
            round_contour(&[(0.05, 0.72), (0.5, 0.68), (0.95, 0.72)]),
        ],
        "cross" => vec![
            line_contour(&[(0.05, 0.05), (0.95, 0.95)]),
            line_contour(&[(0.95, 0.05), (0.05, 0.95)]),
        ],
        "check" => vec![line_contour(&[(0.08, 0.55), (0.38, 0.88), (0.92, 0.14)])],
        "arrow" => vec![
            line_contour(&[(0.05, 0.5), (0.92, 0.5)]),
            line_contour(&[(0.68, 0.22), (0.94, 0.5), (0.68, 0.78)]),
        ],
        "frame" => vec![line_contour(&[
            (0.04, 0.04),
            (0.96, 0.04),
            (0.96, 0.96),
            (0.04, 0.96),
            (0.04, 0.04),
        ])],
        "bracket" => vec![
            line_contour(&[(0.14, 0.04), (0.04, 0.04), (0.04, 0.96), (0.14, 0.96)]),
            line_contour(&[(0.86, 0.04), (0.96, 0.04), (0.96, 0.96), (0.86, 0.96)]),
        ],
        "star" => {
            let tip = |i: usize| on_ring(0.4 * i as f64 - 0.5, 0.48);
            vec![line_contour(&[
                tip(0),
                tip(2),
                tip(4),
                tip(1),
                tip(3),
                tip(0),
            ])]
        }
        "sparkle" => {
            let point = |i: usize| on_ring(0.25 * i as f64 - 0.5, [0.48, 0.13][i % 2]);
            vec![line_contour(&(0..=8).map(point).collect::<Vec<_>>())]
        }
        "burst" => (0..8)
            .map(|i| f64::from(i) * 0.25)
            .map(|turn| line_contour(&[on_ring(turn, 0.28), on_ring(turn, 0.48)]))
            .collect(),
        "scribble" => {
            let side = |i: usize| (0.04 + 0.92 * i as f64 / 12.0, [0.9, 0.1][i % 2]);
            vec![line_contour(&(0..=12).map(side).collect::<Vec<_>>())]
        }
        "spiral" => {
            let turn = |i: usize| on_ring(i as f64 / 12.0, 0.48 * i as f64 / 36.0);
            vec![round_contour(&(0..=36).map(turn).collect::<Vec<_>>())]
        }
        _ => {
            // A circle that runs a little past its start.
            let mut pts = Vec::with_capacity(17);
            for i in 0..=16 {
                let theta = -2.1 + (std::f64::consts::TAU + 0.4) * (i as f64 / 16.0);
                pts.push((0.5 + 0.46 * theta.cos(), 0.5 + 0.46 * theta.sin()));
            }
            vec![round_contour(&pts)]
        }
    };
    serialize_path(&contours).unwrap_or_default()
}

/// A line color that shows on a scene's background: white, or near black on a light one.
fn ink_on(background: &Paint) -> &'static str {
    let ground = match background {
        Paint::Solid(color) => color.as_str(),
        Paint::Gradient(gradient) => gradient.stops.first().map_or("", |stop| &stop.color),
    };
    let against = |ink| contrast_ratio(ink, ground).unwrap_or(0.0);
    if against("#111111") > against("#FFFFFF") {
        "#111111"
    } else {
        "#FFFFFF"
    }
}

/// Expand `doodle` shorthand in `add_layer` / `update_layer` properties.
pub fn with_doodle(
    properties: &Map<String, Value>,
    scene: &Scene,
    layer: Option<&Layer>,
) -> Result<Map<String, Value>, OpsError> {
    let mut rest = properties.clone();
    let Some(doodle_val) = rest.remove("doodle") else {
        return Ok(rest);
    };
    if doodle_val.is_null() || doodle_val == Value::Bool(false) {
        return Ok(rest);
    }
    const DOODLE_FIELDS: [&str; 4] = ["kind", "around", "pad", "seed"];
    if let Some(other) = doodle_val.as_object().and_then(|given| {
        given
            .keys()
            .find(|key| !DOODLE_FIELDS.contains(&key.as_str()))
    }) {
        return Err(OpsError::Operation(format!(
            "doodle has no {other}; it takes {}. The line's width and color are strokeWidth and stroke beside it.",
            DOODLE_FIELDS.join(", ")
        )));
    }
    let (kind, seed, pad, around) = if let Some(s) = doodle_val.as_str() {
        (s.to_string(), 0u32, 16.0, None)
    } else if let Some(obj) = doodle_val.as_object() {
        let k = obj
            .get("kind")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let seed = obj.get("seed").and_then(Value::as_u64).unwrap_or(0) as u32;
        let pad = obj.get("pad").and_then(Value::as_f64).unwrap_or(16.0);
        let around = obj.get("around").and_then(Value::as_str).map(String::from);
        (k, seed, pad, around)
    } else {
        return Err(OpsError::Operation(format!(
            "doodle is a kind ({}) or an options object.",
            DOODLE_KINDS.join(", ")
        )));
    };
    if !DOODLE_KINDS.contains(&kind.as_str()) {
        return Err(OpsError::Operation(format!(
            "doodle kind is {}.",
            DOODLE_KINDS.join(", ")
        )));
    }
    let (dw, dh) = doodle_default_size(&kind);
    let (x_opt, y_opt, w, h) = if let Some(ref target_ref) = around {
        let target = scene
            .layers
            .iter()
            .find(|l| l.id == *target_ref || l.name == *target_ref)
            .ok_or_else(|| {
                OpsError::Operation(format!(
                    "doodle around \"{target_ref}\" is not a layer of this scene."
                ))
            })?;
        if layer.is_some_and(|cur| cur.id == target.id) {
            return Err(OpsError::Operation(
                "doodle around can't be the doodle itself.".to_string(),
            ));
        }
        (
            Some(target.x - pad),
            Some(target.y - pad),
            (target.width + 2.0 * pad).max(1.0),
            (target.height + 2.0 * pad).max(1.0),
        )
    } else {
        let w = rest
            .get("width")
            .and_then(Value::as_f64)
            .filter(|n| *n > 0.0)
            .or_else(|| layer.map(|l| l.width))
            .unwrap_or(dw);
        let h = rest
            .get("height")
            .and_then(Value::as_f64)
            .filter(|n| *n > 0.0)
            .or_else(|| layer.map(|l| l.height))
            .unwrap_or(dh);
        (None, None, w, h)
    };

    let path = build_doodle_path(&kind, seed, w, h);
    if let Some(x) = x_opt {
        rest.insert("x".to_string(), Value::from(x));
    }
    if let Some(y) = y_opt {
        rest.insert("y".to_string(), Value::from(y));
    }
    rest.insert("width".to_string(), Value::from(w));
    rest.insert("height".to_string(), Value::from(h));
    rest.insert("path".to_string(), Value::String(path));
    if layer.is_none() {
        rest.entry("fillEnabled".to_string())
            .or_insert(Value::Bool(false));
        // A doodle is only its line, so a color means the line's.
        let filled = rest.get("fillEnabled") == Some(&Value::Bool(true));
        let color = if filled { None } else { rest.remove("fill") };
        rest.entry("stroke".to_string())
            .or_insert_with(|| color.unwrap_or_else(|| Value::from(ink_on(&scene.background))));
    }
    if layer.is_none_or(|drawn| drawn.stroke_width <= 0.0) {
        rest.entry("strokeWidth".to_string())
            .or_insert_with(|| Value::from((w.min(h) * 0.04).round().clamp(4.0, 12.0)));
    }
    rest.insert(
        "doodleFrom".to_string(),
        serde_json::json!({ "kind": kind, "seed": seed, "pad": pad }),
    );
    Ok(rest)
}

// ---------------------------------------------------------------------------
// Frame shot
// ---------------------------------------------------------------------------

/// Result of `frame_shot`.
#[derive(Debug, Clone)]
pub struct FrameShotResult {
    pub kind: &'static str,
    pub patch: Map<String, Value>,
    pub backdrop: Option<Layer>,
}

/// Extract normalized `(x, y)` subject focus anchor from `layer.extra` (`focus` or `subjectBoxes`).
pub fn extract_focus_anchor(layer: &Layer) -> Option<(f64, f64)> {
    if let Some(focus) = layer.extra.get("focus") {
        if let Some(arr) = focus.as_array()
            && arr.len() >= 2
            && let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64())
            && x.is_finite()
            && y.is_finite()
        {
            return Some((x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)));
        }
        if let Some(obj) = focus.as_object()
            && let (Some(x), Some(y)) = (
                obj.get("x").and_then(Value::as_f64),
                obj.get("y").and_then(Value::as_f64),
            )
            && x.is_finite()
            && y.is_finite()
        {
            return Some((x.clamp(0.0, 1.0), y.clamp(0.0, 1.0)));
        }
    }
    // `mark_subject` keeps boxes in % of the picture at seconds of the file: the middle of what the
    // boxes of the stretch this layer plays hold together.
    let set = layer.extra.get("subjectBoxes")?;
    if set["src"].as_str() != Some(&layer.src) {
        return None;
    }
    let [from, to] = [0.0, layer.media_duration]
        .map(|into| media_frame_state(layer, layer.media_start + into).source_time);
    let mut held: Option<[f64; 4]> = None;
    for entry in set["boxes"].as_array()? {
        let [x, y, w, h] = [0, 1, 2, 3].map(|side| entry["box"][side].as_f64());
        let (Some(at), Some(x), Some(y), Some(w), Some(h)) = (entry["at"].as_f64(), x, y, w, h)
        else {
            continue;
        };
        if layer.layer_type == LayerType::Video && !(from - 0.25..=to + 0.25).contains(&at) {
            continue;
        }
        let [x0, y0, x1, y1] = held.unwrap_or([x, y, x + w, y + h]);
        held = Some([x0.min(x), y0.min(y), x1.max(x + w), y1.max(y + h)]);
    }
    let [x0, y0, x1, y1] = held?;
    Some((
        ((x0 + x1) / 200.0).clamp(0.0, 1.0),
        ((y0 + y1) / 200.0).clamp(0.0, 1.0),
    ))
}

/// Layout a video or image layer as a full-frame focal cover inside the scene frame.
/// Retires the floating rounded-corner blur-fill card fallback as default (`radius: 0`,
/// `shadow: null`, no backdrop layer).
pub fn frame_shot(
    scene: &Scene,
    layer: &Layer,
    src_width: f64,
    src_height: f64,
    _taken: &HashSet<String>,
) -> Result<FrameShotResult, OpsError> {
    if !matches!(layer.layer_type, LayerType::Video | LayerType::Image) {
        return Err(OpsError::Operation(format!(
            "frame needs a video or image layer; {} is a {} layer.",
            layer.name,
            layer.layer_type.as_str()
        )));
    }
    if layer.parent_id.is_some() {
        return Err(OpsError::Operation(format!(
            "{} is inside a group: frame works on a layer of the scene itself (take it out of the group, or frame the group's footage before grouping).",
            layer.name
        )));
    }
    if !(src_width > 0.0 && src_height > 0.0) {
        return Err(OpsError::Operation(format!(
            "frame needs the size of {}'s file (import it with import_media first).",
            layer.name
        )));
    }

    if layer.layer_type == LayerType::Video {
        let _range = media_playback_range(layer, scene.duration);
        let _ = media_frame_state(layer, 0.0);
    }

    let focus = extract_focus_anchor(layer);
    let (x, y, w, h) = geom_cover_box(src_width, src_height, scene.width, scene.height, focus, 1.0);
    let mut patch = Map::new();
    patch.insert("x".to_string(), Value::from(x));
    patch.insert("y".to_string(), Value::from(y));
    patch.insert("width".to_string(), Value::from(w));
    patch.insert("height".to_string(), Value::from(h));
    patch.insert("radius".to_string(), Value::from(0.0));
    patch.insert("shadow".to_string(), Value::Null);
    Ok(FrameShotResult {
        kind: "fill",
        patch,
        backdrop: None,
    })
}

/// Keep `same_json_value` imported cleanly.
#[allow(dead_code)]
fn _same_helper(a: &Value, b: &Value) -> bool {
    same_json_value(a, b)
}
