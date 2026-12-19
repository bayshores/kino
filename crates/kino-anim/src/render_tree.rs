//! Renderer-agnostic `RenderTree` display-list IR consumed by `kino-render-gpu` and `kino-quality`.
//!
//! `build_render_tree(doc, scene_id, time, opts)` expands linked components, applies scene finish
//! and letterbox plates, evaluates animations and effects, resolves paint order, masks, clips,
//! wipes, 2D + 4x4 tilt transforms, media frame states, text layout hooks, and world bounding boxes.

use std::collections::{HashMap, HashSet};

use kino_geom::bounds::{BoundingBox, RectEdges, box_around, sized_box, union_box};
use kino_geom::matrix::{Affine2D, LayerTransform, Point, layer_matrix};
use kino_geom::tilt::{
    DEFAULT_PERSPECTIVE, Mat4, TiltState, has_tilt, tilt_matrix4_around_pivot, tilt_pivot,
    tilted_bounds,
};
use kino_schema::{
    BackgroundBlur, Document, FillRule, Glass, Layer, LayerType, MaskMode, Paint, Scene,
    SceneFinish, Shadow, StackedShadow, StrokeAlign, StrokeSpec, TextStyleRange,
};
use kino_text::{FontRegistry, ShapedText, layout_text};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::AnimError;
use crate::components::{ExpandComponentsOptions, expand_components};
use crate::effects::{EvaluatedEffect, effects_at};
use crate::evaluate::{
    EvalContext, RevealState, WipeEdges, WipeField, background_paint_at, evaluate_layer,
    highpass_at, letterbox_bar, lowpass_at, mask_style, mask_switched_off, normalize_reveal_value,
    speed_at, volume_at, wipe_edges, wipe_field, with_scene_finish,
};
use crate::playback::{
    MediaFrameState, has_media_play, layer_to_text_style, media_design_time, media_frame_state,
    media_sound_time, resolve_playback,
};

/// Options controlling `build_render_tree`.
#[derive(Default)]
pub struct RenderTreeOptions<'a> {
    /// When `true`, skips animations, finish plates, and playback visibility (design canvas mode).
    pub design: bool,
    /// Include synthetic finish and letterbox plates (default `true` when `!design`).
    pub include_finish: bool,
    /// Include audio layers in `audio_tracks` (always populated when present).
    pub fonts: Option<&'a FontRegistry>,
    /// Whether to run text shaping/layout when `fonts` is provided.
    pub shape_text: bool,
}

impl<'a> RenderTreeOptions<'a> {
    pub fn render_default() -> Self {
        Self {
            design: false,
            include_finish: true,
            fonts: None,
            shape_text: false,
        }
    }
}

/// Complete evaluated 2D + 3D tilt transform for a `RenderNode`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderTransform {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
    pub rotation: f64,
    pub scale_x: f64,
    pub scale_y: f64,
    pub skew_x: f64,
    pub skew_y: f64,
    pub anchor: Option<[f64; 2]>,
    pub local_matrix: Affine2D,
    pub world_matrix: Affine2D,
    pub has_tilt: bool,
    pub tilt_state: Option<TiltState>,
    pub tilt_matrix: Option<Mat4>,
}

/// Evaluated reveal/wipe geometry attached to a `RenderNode`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderReveal {
    pub state: RevealState,
    pub hidden: bool,
    pub is_general: bool,
    pub field: Option<WipeField>,
    pub edges: Option<WipeEdges>,
}

/// Evaluated media state for video, image (GIF), or audio layers.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderMediaState {
    pub src: String,
    pub frame: MediaFrameState,
    pub sound_time: f64,
    pub volume: f64,
    pub lowpass_hz: f64,
    pub highpass_hz: f64,
    pub speed: f64,
}

/// Evaluated text payload and optional shaped `TextLayout` hook.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderTextData {
    pub text: String,
    pub font_family: String,
    pub font_source: String,
    pub font_size: f64,
    pub font_weight: f64,
    pub line_height: f64,
    pub letter_spacing: f64,
    pub style_ranges: Vec<TextStyleRange>,
    pub shaped: Option<ShapedText>,
}

/// Evaluated mask applied to a node or mask-group subtree.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderMask {
    pub mask_node: Box<RenderNode>,
    pub mode: MaskMode,
    pub invert: bool,
}

/// Layer-type-specific geometry/content payload.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum RenderNodeKind {
    Rectangle {
        radius: f64,
        corner_radii: Option<[f64; 4]>,
    },
    Ellipse {
        donut: f64,
        sweep: f64,
        start_angle: f64,
    },
    Star {
        spikes: f64,
        star_thickness: f64,
    },
    Path {
        d: String,
        fill_rule: FillRule,
    },
    Text(Box<RenderTextData>),
    Image {
        radius: f64,
        corner_radii: Option<[f64; 4]>,
    },
    Video {
        radius: f64,
        corner_radii: Option<[f64; 4]>,
    },
    Group {
        radius: f64,
        corner_radii: Option<[f64; 4]>,
        clip_content: bool,
        is_mask_group: bool,
    },
    Script {
        script: String,
        values: Value,
    },
    Audio,
    Component,
}

/// One node in the renderer-agnostic display-list IR.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderNode {
    pub id: String,
    pub name: String,
    pub layer_type: LayerType,
    pub visible: bool,
    pub opacity: f64,
    pub blend_mode: String,
    pub transform: RenderTransform,
    pub fill: Paint,
    pub fill_enabled: bool,
    pub stroke: Paint,
    pub stroke_width: f64,
    pub stroke_align: StrokeAlign,
    pub strokes: Vec<StrokeSpec>,
    pub shadow: Option<Shadow>,
    pub shadows: Vec<StackedShadow>,
    pub blur: f64,
    pub background_blur: Option<BackgroundBlur>,
    pub glass: Option<Glass>,
    pub reveal: Option<RenderReveal>,
    pub effects: Vec<EvaluatedEffect>,
    pub effect_preset: Option<Value>,
    pub media: Option<RenderMediaState>,
    pub mask: Option<RenderMask>,
    pub kind: RenderNodeKind,
    pub children: Vec<RenderNode>,
    pub world_bounds: Option<BoundingBox>,
    /// Preserves evaluated extension channels (trim paths, repeater, modifiers, component metadata).
    pub extra: Value,
    /// Traced line art (`trace_image lines:true`): the renderer draws, in place of `d`, the
    /// drawing its clip shows now, read from the side file (`lineArt.js` lineArtPathAt).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_art: Option<RenderLineArt>,
}

/// Which drawing of a line art side file a path node shows: the one at `source_time` seconds
/// of the clip it was traced from.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderLineArt {
    pub src: String,
    pub source_time: f64,
}

/// A line art path layer's clip time at scene `time`: the source second its clip (`lineArt.of`)
/// shows then on the clip's own clock, 0 for a still, or the scene time when the clip is gone.
fn line_art_for(layer: &Layer, items: &[TreeItem<'_>], time: f64) -> Option<RenderLineArt> {
    if layer.layer_type != LayerType::Path {
        return None;
    }
    let line_art = layer.extra.get("lineArt")?;
    let src = line_art.get("src")?.as_str()?.to_string();
    let of = line_art.get("of").and_then(Value::as_str);
    let clip = of.and_then(|id| items.iter().find(|item| item.layer.id == id));
    let source_time = match clip.map(|item| item.layer) {
        Some(clip) if clip.layer_type == LayerType::Video => {
            media_frame_state(clip, resolve_playback(clip, time).time).source_time
        }
        Some(_) => 0.0,
        None => time,
    };
    Some(RenderLineArt {
        src,
        source_time: if source_time.is_finite() {
            source_time
        } else {
            0.0
        },
    })
}

/// Evaluated audio track entry in a scene at `time`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderAudioTrack {
    pub layer_id: String,
    pub name: String,
    pub layer_type: LayerType,
    pub media: RenderMediaState,
    pub visible: bool,
}

/// Top-level renderer-agnostic display-list IR for one scene at `time`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderTree {
    pub scene_id: String,
    pub scene_name: String,
    pub time: f64,
    pub width: f64,
    pub height: f64,
    pub duration: f64,
    pub background: Option<Paint>,
    pub finish: Option<SceneFinish>,
    pub letterbox_ratio: Option<f64>,
    pub letterbox_bar_px: f64,
    pub shutter_angle: Option<f64>,
    pub nodes: Vec<RenderNode>,
    pub audio_tracks: Vec<RenderAudioTrack>,
}

struct TreeItem<'a> {
    layer: &'a Layer,
    children: Vec<usize>,
}

fn build_layer_hierarchy(layers: &[Layer]) -> Result<(Vec<TreeItem<'_>>, Vec<usize>), AnimError> {
    let mut id_to_idx: HashMap<&str, usize> = HashMap::with_capacity(layers.len());
    let mut items: Vec<TreeItem<'_>> = Vec::with_capacity(layers.len());
    for (idx, layer) in layers.iter().enumerate() {
        id_to_idx.insert(layer.id.as_str(), idx);
        items.push(TreeItem {
            layer,
            children: Vec::new(),
        });
    }
    let mut roots = Vec::new();
    for (idx, layer) in layers.iter().enumerate() {
        match layer.parent_id.as_deref() {
            Some(pid) => {
                if let Some(&pidx) = id_to_idx.get(pid) {
                    items[pidx].children.push(idx);
                } else {
                    roots.push(idx);
                }
            }
            None => roots.push(idx),
        }
    }

    // Cycle check matching `render.js makeTree`.
    let mut visiting = HashSet::new();
    let mut checked = HashSet::new();
    fn visit(
        idx: usize,
        items: &[TreeItem<'_>],
        visiting: &mut HashSet<usize>,
        checked: &mut HashSet<usize>,
    ) -> Result<(), AnimError> {
        if !visiting.insert(idx) {
            return Err(AnimError::InvalidParameter(
                "Layer parent references contain a cycle.".to_string(),
            ));
        }
        if checked.contains(&idx) {
            visiting.remove(&idx);
            return Ok(());
        }
        for &child in &items[idx].children {
            visit(child, items, visiting, checked)?;
        }
        visiting.remove(&idx);
        checked.insert(idx);
        Ok(())
    }
    for &root in &roots {
        visit(root, &items, &mut visiting, &mut checked)?;
    }
    if checked.len() != items.len() {
        return Err(AnimError::InvalidParameter(
            "Layer parent references contain an unreachable cycle.".to_string(),
        ));
    }
    Ok((items, roots))
}

#[inline]
fn apply_affine_point(m: Affine2D, x: f64, y: f64) -> Point {
    let [a, b, c, d, e, f] = m.0;
    Point::new(a * x + c * y + e, b * x + d * y + f)
}

fn compute_world_bounds(
    local_w: f64,
    local_h: f64,
    world_matrix: Affine2D,
    tilt_state: Option<&TiltState>,
    local_x: f64,
    local_y: f64,
    children: &[RenderNode],
) -> Option<BoundingBox> {
    let mut rects: Vec<RectEdges> = Vec::new();
    if local_w > 0.0 && local_h > 0.0 {
        if let Some(ts) = tilt_state {
            if has_tilt(ts) {
                let b = tilted_bounds(
                    ts,
                    BoundingBox {
                        x: local_x,
                        y: local_y,
                        width: local_w,
                        height: local_h,
                    },
                );
                let corners = [
                    apply_affine_point(world_matrix, b.x, b.y),
                    apply_affine_point(world_matrix, b.x + b.width, b.y),
                    apply_affine_point(world_matrix, b.x + b.width, b.y + b.height),
                    apply_affine_point(world_matrix, b.x, b.y + b.height),
                ];
                if let Some(e) = box_around(&corners) {
                    rects.push(e);
                }
            } else {
                let corners = [
                    apply_affine_point(world_matrix, 0.0, 0.0),
                    apply_affine_point(world_matrix, local_w, 0.0),
                    apply_affine_point(world_matrix, local_w, local_h),
                    apply_affine_point(world_matrix, 0.0, local_h),
                ];
                if let Some(e) = box_around(&corners) {
                    rects.push(e);
                }
            }
        } else {
            let corners = [
                apply_affine_point(world_matrix, 0.0, 0.0),
                apply_affine_point(world_matrix, local_w, 0.0),
                apply_affine_point(world_matrix, local_w, local_h),
                apply_affine_point(world_matrix, 0.0, local_h),
            ];
            if let Some(e) = box_around(&corners) {
                rects.push(e);
            }
        }
    }
    for child in children {
        if let Some(cb) = child.world_bounds {
            rects.push(RectEdges {
                left: cb.x,
                top: cb.y,
                right: cb.x + cb.width,
                bottom: cb.y + cb.height,
            });
        }
    }
    union_box(&rects).map(sized_box)
}

fn evaluate_reveal_for(state: &Layer) -> Option<RenderReveal> {
    let raw = state.extra.get("reveal")?;
    let reveal = normalize_reveal_value(Some(raw));
    if reveal.progress >= 1.0 && !reveal.is_general() {
        return None;
    }
    let hidden = reveal.progress <= 0.0 || state.width <= 0.0 || state.height <= 0.0;
    let is_general = reveal.is_general();
    let (field, edges) = if !hidden && reveal.progress < 1.0 && is_general {
        let f = wipe_field(state.width, state.height, &reveal);
        let invert = reveal.invert == Some(true);
        let mut eff_field = f.clone();
        if invert {
            eff_field.settings.edge_width = 0.0;
        }
        let prog = if invert {
            1.0 - reveal.progress
        } else {
            reveal.progress
        };
        let e = wipe_edges(&eff_field, prog, reveal.softness);
        (Some(f), Some(e))
    } else {
        (None, None)
    };
    Some(RenderReveal {
        state: reveal,
        hidden,
        is_general,
        field,
        edges,
    })
}

fn evaluate_media_for(layer: &Layer, time: f64, design: bool) -> Option<RenderMediaState> {
    if !matches!(
        layer.layer_type,
        LayerType::Video | LayerType::Image | LayerType::Audio
    ) {
        return None;
    }
    let clock = if design {
        time
    } else {
        resolve_playback(layer, time).time
    };
    let frame = if design {
        MediaFrameState {
            visible: true,
            playing: false,
            source_time: if has_media_play(layer) {
                media_design_time(layer)
            } else {
                0.0
            },
        }
    } else {
        media_frame_state(layer, clock)
    };
    let sound_time = if matches!(layer.layer_type, LayerType::Video | LayerType::Audio) {
        media_sound_time(layer, clock)
    } else {
        0.0
    };
    let volume = if matches!(layer.layer_type, LayerType::Video | LayerType::Audio) {
        if design {
            layer.volume
        } else {
            volume_at(layer, time)
        }
    } else {
        0.0
    };
    let lowpass_hz = if matches!(layer.layer_type, LayerType::Video | LayerType::Audio) {
        lowpass_at(layer, time)
    } else {
        0.0
    };
    let highpass_hz = if matches!(layer.layer_type, LayerType::Video | LayerType::Audio) {
        highpass_at(layer, time)
    } else {
        0.0
    };
    let speed = if has_media_play(layer) {
        speed_at(layer, clock)
    } else {
        1.0
    };
    Some(RenderMediaState {
        src: layer.src.clone(),
        frame,
        sound_time,
        volume,
        lowpass_hz,
        highpass_hz,
        speed,
    })
}

struct TreeBuildCtx<'a> {
    items: &'a [TreeItem<'a>],
    scene: &'a Scene,
    time: f64,
    opts: &'a RenderTreeOptions<'a>,
    reduced_motion: bool,
}

fn build_node(
    idx: usize,
    bctx: &TreeBuildCtx<'_>,
    parent_world: Affine2D,
    audio_tracks: &mut Vec<RenderAudioTrack>,
) -> Result<RenderNode, AnimError> {
    let items = bctx.items;
    let scene = bctx.scene;
    let time = bctx.time;
    let opts = bctx.opts;
    let layer = items[idx].layer;
    let state = if opts.design {
        crate::evaluate::effective_box_style(layer)
    } else {
        let ctx = EvalContext {
            unit_index: 0,
            unit_count: 1,
            unit: None,
            unit_groups: None,
            text_unit_bounds: None,
            fonts: opts.fonts,
        };
        let mut evaluated = evaluate_layer(layer, time, &ctx)?;
        crate::evaluate::apply_scene_drift(&mut evaluated, scene, idx, time, bctx.reduced_motion);
        evaluated
    };

    let local_tf = LayerTransform {
        x: state.x,
        y: state.y,
        width: state.width,
        height: state.height,
        rotation: state.rotation,
        scale_x: state.scale_x,
        scale_y: state.scale_y,
        skew_x: state.skew_x,
        skew_y: state.skew_y.unwrap_or(0.0),
        anchor: state.anchor,
    };
    let local_matrix = layer_matrix(&local_tf);
    let world_matrix = parent_world.multiply(local_matrix);

    let tilt = TiltState {
        rotate_x: state.rotate_x.unwrap_or(0.0),
        rotate_y: state.rotate_y.unwrap_or(0.0),
        perspective: state.perspective.unwrap_or(DEFAULT_PERSPECTIVE),
    };
    let tilted = has_tilt(&tilt);
    let tilt_matrix = if tilted {
        let pv = tilt_pivot(state.x, state.y, state.width, state.height);
        Some(tilt_matrix4_around_pivot(&tilt, pv))
    } else {
        None
    };

    let transform = RenderTransform {
        x: state.x,
        y: state.y,
        width: state.width,
        height: state.height,
        rotation: state.rotation,
        scale_x: state.scale_x,
        scale_y: state.scale_y,
        skew_x: state.skew_x,
        skew_y: state.skew_y.unwrap_or(0.0),
        anchor: state.anchor,
        local_matrix,
        world_matrix,
        has_tilt: tilted,
        tilt_state: tilted.then_some(tilt),
        tilt_matrix,
    };

    let effects = if opts.design {
        Vec::new()
    } else {
        effects_at(layer, time)?
    };
    let effect_preset = state.extra.get("effectPreset").cloned();
    let reveal = evaluate_reveal_for(&state);
    let media = evaluate_media_for(layer, time, opts.design);

    if let Some(ref m) = media
        && matches!(layer.layer_type, LayerType::Audio | LayerType::Video)
    {
        audio_tracks.push(RenderAudioTrack {
            layer_id: state.id.clone(),
            name: state.name.clone(),
            layer_type: state.layer_type,
            media: m.clone(),
            visible: state.visible,
        });
    }

    let children = if !items[idx].children.is_empty() {
        let mask_group = if state.is_mask_group {
            Some(layer)
        } else {
            None
        };
        build_siblings(
            &items[idx].children,
            bctx,
            world_matrix,
            mask_group,
            audio_tracks,
        )?
    } else {
        Vec::new()
    };

    let kind = match state.layer_type {
        LayerType::Rectangle => RenderNodeKind::Rectangle {
            radius: state.radius,
            corner_radii: state.corner_radii,
        },
        LayerType::Ellipse => RenderNodeKind::Ellipse {
            donut: state.donut,
            sweep: state.sweep,
            start_angle: state.start_angle,
        },
        LayerType::Star => RenderNodeKind::Star {
            spikes: state.spikes,
            star_thickness: state.star_thickness,
        },
        LayerType::Path => RenderNodeKind::Path {
            d: state.path.clone(),
            fill_rule: state.fill_rule.unwrap_or(FillRule::Nonzero),
        },
        LayerType::Text => {
            let shaped = if opts.shape_text {
                opts.fonts.and_then(|reg| {
                    let style = layer_to_text_style(&state);
                    layout_text(&style, reg).ok()
                })
            } else {
                None
            };
            RenderNodeKind::Text(Box::new(RenderTextData {
                text: state.text.clone(),
                font_family: state.font_family.clone(),
                font_source: state.font_source.clone(),
                font_size: state.font_size,
                font_weight: state.font_weight,
                line_height: state.line_height,
                letter_spacing: state.letter_spacing,
                style_ranges: state.text_style_ranges.clone().unwrap_or_default(),
                shaped,
            }))
        }
        LayerType::Image => RenderNodeKind::Image {
            radius: state.radius,
            corner_radii: state.corner_radii,
        },
        LayerType::Video => RenderNodeKind::Video {
            radius: state.radius,
            corner_radii: state.corner_radii,
        },
        LayerType::Group => RenderNodeKind::Group {
            radius: state.radius,
            corner_radii: state.corner_radii,
            clip_content: state.clip_content,
            is_mask_group: state.is_mask_group,
        },
        LayerType::Script => RenderNodeKind::Script {
            script: state.script.clone().unwrap_or_default(),
            values: serde_json::to_value(state.values.clone().unwrap_or_default())
                .unwrap_or(Value::Null),
        },
        LayerType::Audio => RenderNodeKind::Audio,
        LayerType::Component => RenderNodeKind::Component,
    };

    let world_bounds = if state.layer_type == LayerType::Audio || !state.visible {
        None
    } else {
        compute_world_bounds(
            state.width,
            state.height,
            world_matrix,
            transform.tilt_state.as_ref(),
            state.x,
            state.y,
            &children,
        )
    };

    Ok(RenderNode {
        id: state.id,
        name: state.name,
        layer_type: state.layer_type,
        visible: state.visible,
        opacity: state.opacity.clamp(0.0, 1.0),
        blend_mode: state.blend_mode,
        transform,
        fill: state.fill,
        fill_enabled: state.fill_enabled,
        stroke: state.stroke,
        stroke_width: state.stroke_width,
        stroke_align: state.stroke_align,
        strokes: state.strokes.unwrap_or_default(),
        shadow: state.shadow,
        shadows: state.shadows.unwrap_or_default(),
        blur: state.blur,
        background_blur: state.background_blur,
        glass: state.glass,
        reveal,
        effects,
        effect_preset,
        media,
        mask: None,
        kind,
        children,
        world_bounds,
        extra: with_boil_step(
            serde_json::to_value(&state.extra).unwrap_or(Value::Null),
            time,
        ),
        line_art: if opts.design {
            None
        } else {
            line_art_for(layer, items, time)
        },
    })
}

/// A boiling rough edge (`roughenBoil`, steps a second) draws a new seed each step; the step
/// goes into the node so the rasterizer, which has no clock, draws it and its cache tells the
/// steps apart (shapeModifiers.js modifiersOf).
fn with_boil_step(mut extra: Value, time: f64) -> Value {
    let boil = extra
        .get("roughenBoil")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    if boil > 0.0
        && boil.is_finite()
        && time.is_finite()
        && let Some(map) = extra.as_object_mut()
    {
        let step = (time * boil.min(30.0) + 1e-6).floor();
        map.insert("roughenBoilStep".to_string(), Value::from(step));
    }
    extra
}

/// Resolves sibling paint order, mask groups, and adjacent sibling masks (`render.js renderSiblings`).
fn build_siblings(
    indices: &[usize],
    bctx: &TreeBuildCtx<'_>,
    parent_world: Affine2D,
    mask_group: Option<&Layer>,
    audio_tracks: &mut Vec<RenderAudioTrack>,
) -> Result<Vec<RenderNode>, AnimError> {
    let items = bctx.items;
    let time = bctx.time;
    let opts = bctx.opts;
    if let Some(group_layer) = mask_group
        && let Some(pos) = indices.iter().position(|&i| items[i].layer.is_mask)
    {
        let mask_idx = indices[pos];
        let mask_layer = items[mask_idx].layer;
        if mask_layer.visible {
            if mask_switched_off(mask_layer, time, opts.design) {
                let rest: Vec<usize> = indices
                    .iter()
                    .enumerate()
                    .filter(|&(i, _)| i != pos)
                    .map(|(_, &idx)| idx)
                    .collect();
                return build_siblings(&rest, bctx, parent_world, None, audio_tracks);
            }
            let mut below =
                build_siblings(&indices[..pos], bctx, parent_world, None, audio_tracks)?;
            let above_indices = &indices[pos + 1..];
            if !above_indices.iter().any(|&i| items[i].layer.visible) {
                return Ok(below);
            }
            let (invert, mode) = mask_style(mask_layer, Some(group_layer));
            let mask_node = build_node(mask_idx, bctx, parent_world, audio_tracks)?;
            let masked_children =
                build_siblings(above_indices, bctx, parent_world, None, audio_tracks)?;
            let group_bounds =
                compute_world_bounds(0.0, 0.0, parent_world, None, 0.0, 0.0, &masked_children);
            let wrapper = RenderNode {
                id: format!("{}-masked", mask_layer.id),
                name: format!("{} (Masked)", mask_layer.name),
                layer_type: LayerType::Group,
                visible: true,
                opacity: 1.0,
                blend_mode: "normal".to_string(),
                transform: RenderTransform {
                    x: 0.0,
                    y: 0.0,
                    width: 0.0,
                    height: 0.0,
                    rotation: 0.0,
                    scale_x: 1.0,
                    scale_y: 1.0,
                    skew_x: 0.0,
                    skew_y: 0.0,
                    anchor: None,
                    local_matrix: Affine2D::IDENTITY,
                    world_matrix: parent_world,
                    has_tilt: false,
                    tilt_state: None,
                    tilt_matrix: None,
                },
                fill: Paint::Solid("#000000".to_string()),
                fill_enabled: false,
                stroke: Paint::Solid("#000000".to_string()),
                stroke_width: 0.0,
                stroke_align: StrokeAlign::Center,
                strokes: Vec::new(),
                shadow: None,
                shadows: Vec::new(),
                blur: 0.0,
                background_blur: None,
                glass: None,
                reveal: None,
                effects: Vec::new(),
                effect_preset: None,
                media: None,
                mask: Some(RenderMask {
                    mask_node: Box::new(mask_node),
                    mode,
                    invert,
                }),
                kind: RenderNodeKind::Group {
                    radius: 0.0,
                    corner_radii: None,
                    clip_content: false,
                    is_mask_group: false,
                },
                children: masked_children,
                world_bounds: group_bounds,
                extra: Value::Null,
                line_art: None,
            };
            below.push(wrapper);
            return Ok(below);
        }
    }

    let visible_indices: Vec<usize> = indices
        .iter()
        .copied()
        .filter(|&i| items[i].layer.visible)
        .collect();
    let mut output = Vec::with_capacity(visible_indices.len());
    let mut i = 0usize;
    while i < visible_indices.len() {
        let idx = visible_indices[i];
        let layer = items[idx].layer;
        if layer.is_mask {
            if i + 1 >= visible_indices.len() || items[visible_indices[i + 1]].layer.is_mask {
                return Err(AnimError::InvalidParameter(format!(
                    "Mask layer \"{}\" needs a following visible layer.",
                    layer.name
                )));
            }
            let target_idx = visible_indices[i + 1];
            i += 2;
            let mut target_node = build_node(target_idx, bctx, parent_world, audio_tracks)?;
            if !mask_switched_off(layer, time, opts.design) {
                let (invert, mode) = mask_style(layer, None);
                let mask_node = build_node(idx, bctx, parent_world, audio_tracks)?;
                target_node.mask = Some(RenderMask {
                    mask_node: Box::new(mask_node),
                    mode,
                    invert,
                });
            }
            output.push(target_node);
            continue;
        }
        output.push(build_node(idx, bctx, parent_world, audio_tracks)?);
        i += 1;
    }
    Ok(output)
}

/// Builds the complete renderer-agnostic `RenderTree` display list for `scene_id` at `time`.
pub fn build_render_tree(
    document: &Document,
    scene_id: &str,
    time: f64,
    opts: &RenderTreeOptions<'_>,
) -> Result<RenderTree, AnimError> {
    build_render_tree_with_reduced_motion(document, scene_id, time, opts, false)
}

/// Builds a `RenderTree` for `scene_id` with an explicit `reduced_motion` override
/// (suppressing `scene.drift` hold motion without mutating `RenderTreeOptions`).
pub fn build_render_tree_with_reduced_motion(
    document: &Document,
    scene_id: &str,
    time: f64,
    opts: &RenderTreeOptions<'_>,
    reduced_motion: bool,
) -> Result<RenderTree, AnimError> {
    if !time.is_finite() {
        return Err(AnimError::InvalidParameter(
            "time must be a finite number".to_string(),
        ));
    }
    let expanded = expand_components(
        document,
        scene_id,
        &ExpandComponentsOptions {
            selected_id: None,
            fresh_ids: false,
            camera: true,
            fonts: opts.fonts,
        },
    )?;
    build_render_tree_for_scene_with_reduced_motion(&expanded, time, opts, reduced_motion)
}

/// Builds a `RenderTree` directly from an already-expanded `Scene`.
pub fn build_render_tree_for_scene(
    scene: &Scene,
    time: f64,
    opts: &RenderTreeOptions<'_>,
) -> Result<RenderTree, AnimError> {
    build_render_tree_for_scene_with_reduced_motion(scene, time, opts, false)
}

/// Builds a `RenderTree` directly from an already-expanded `Scene` with an explicit
/// `reduced_motion` override (suppressing `scene.drift` hold motion).
pub fn build_render_tree_for_scene_with_reduced_motion(
    scene: &Scene,
    time: f64,
    opts: &RenderTreeOptions<'_>,
    reduced_motion: bool,
) -> Result<RenderTree, AnimError> {
    let drawn = if !opts.design && opts.include_finish {
        with_scene_finish(scene)
    } else {
        scene.clone()
    };
    let background = background_paint_at(&drawn, time, opts.design)?;
    let (items, roots) = build_layer_hierarchy(&drawn.layers)?;
    let mut audio_tracks = Vec::new();
    let bctx = TreeBuildCtx {
        items: &items,
        scene: &drawn,
        time,
        opts,
        reduced_motion,
    };
    let nodes = build_siblings(&roots, &bctx, Affine2D::IDENTITY, None, &mut audio_tracks)?;
    let bar_px = letterbox_bar(drawn.width, drawn.height, drawn.letterbox);

    Ok(RenderTree {
        scene_id: drawn.id,
        scene_name: drawn.name,
        time,
        width: drawn.width,
        height: drawn.height,
        duration: drawn.duration,
        background,
        finish: drawn.finish,
        letterbox_ratio: drawn.letterbox,
        letterbox_bar_px: bar_px,
        shutter_angle: drawn.shutter_angle,
        nodes,
        audio_tracks,
    })
}
