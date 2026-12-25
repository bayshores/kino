//! Renderer-agnostic `RenderTree` display-list IR consumed by `kino-render-gpu` and `kino-quality`.
//!
//! `build_render_tree(doc, scene_id, time, opts)` expands linked components, applies scene finish
//! and letterbox plates, evaluates animations and effects, resolves paint order, masks, clips,
//! wipes, 2D + 4x4 tilt transforms, media frame states, text layout hooks, and world bounding boxes.

use std::cell::OnceCell;
use std::collections::{HashMap, HashSet};

use kino_geom::bounds::{BoundingBox, RectEdges, box_around, sized_box, union_box};
use kino_geom::camera::{CameraState, camera_with_handheld};
use kino_geom::matrix::{Affine2D, LayerTransform, Point, layer_matrix};
use kino_geom::modifiers::{RepeaterConfig, repeat_bounds};
use kino_geom::room::{Card, camera_turn, turn_in_room};
use kino_geom::tilt::{
    DEFAULT_PERSPECTIVE, Mat4, TiltState, has_tilt, tilt_matrix4_around_pivot, tilt_pivot,
    tilted_bounds,
};
use kino_schema::{
    Animation, BackgroundBlur, DepthCutSpec, Document, EasingSpec, FillRule, Glass, Layer,
    LayerMaterialSpec, LayerType, MaskMode, Paint, ProceduralBackdropSpec, Scene, SceneFinish,
    Shadow, StackedShadow, StandSpec, StrokeAlign, StrokeSpec, TextEffect as SchemaTextEffect,
    TextPathSpec, TextStyleRange, TextUnit, TextUnitOrder as SchemaTextUnitOrder,
};
use kino_text::{
    CounterOp, CounterSpec, Easing as TextEasing, FontRegistry, ShapedGlyph, ShapedText,
    TextChangeOp, TextEffect as KinoTextEffect, TextEffectPreset, TextLayoutInput, TextTimelineOp,
    TextUnitBox, TextUnitMode, TextUnitOrder as KinoTextUnitOrder, TextUnitVisualState,
    apply_text_effect, easing_at as text_easing_at, is_string_drawn, layout_text_with_path,
    resize_text_box, text_range_progress as text_fx_range_progress, text_schedule_at, text_units,
    unit_delay as text_fx_unit_delay, unit_glyphs,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::AnimError;
use crate::bend::Bent;
use crate::components::{ExpandComponentsOptions, expand_components};
use crate::effects::{EvaluatedEffect, effects_at};
use crate::evaluate::STEPS_AT;
use crate::evaluate::{
    EvalContext, OrderedVisibilityOp, RevealState, UnitGroupPosition, WipeEdges, WipeField,
    background_paint_at, enabled_animations, evaluate_layer, flatten_animations, highpass_at,
    letterbox_bar, lowpass_at, mask_style, mask_switched_off, normalize_reveal_value,
    ordered_visibility_operations, parse_range_selectors, resolve_initial_animations, shown_by,
    speed_at, text_loop_unit, volume_at, wipe_edges, wipe_field, with_scene_finish,
};
use crate::playback::{
    MediaFrameState, has_media_play, layer_to_text_style, media_design_time, media_frame_state,
    media_shown, media_sound_time, resolve_playback, resolve_sound,
};
use crate::still::hold_programs;
use crate::unseen::{Read, take_marks};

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
    #[serde(default)]
    pub z: f64,
    #[serde(default)]
    pub world_z: f64,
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
    /// For a layer that stands in a filmed place, how that camera sees places counted from the
    /// middle of its bottom edge (x right, y up, z to the viewer, in its own pixels): three rows of
    /// four, that give scene pixels times the distance, and the distance.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub room: Option<Box<[f64; 12]>>,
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

/// One independently animated text unit (letter, word, line, or change-text/counter unit)
/// evaluated in the text node's local coordinate space.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderTextUnit {
    pub text: String,
    /// Placed glyphs in the unit's local layout coordinate space (with `line.x` and `line.y` added).
    pub glyphs: Vec<ShapedGlyph>,
    /// Affine transform from the unit's local text space into the node's local coordinate space.
    pub local_matrix: Affine2D,
    /// Evaluated text box dimensions for gradient paint sizing.
    pub width: f64,
    pub height: f64,
    pub opacity: f64,
    pub blur: f64,
    pub fill: Paint,
    pub fill_enabled: bool,
    pub stroke: Paint,
    pub stroke_width: f64,
    pub stroke_align: StrokeAlign,
    pub strokes: Vec<StrokeSpec>,
    /// Baseline clip quads in the node's local coordinate space (`textClip: true`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub clip_polygons: Vec<[[f64; 2]; 4]>,
    pub visible: bool,
    /// Which string, line and word it is part of, for programs that move whole words or lines.
    #[serde(skip)]
    pub part_of: TextPartOf,
}

/// The string (a text change can show two at once), line and word one text unit belongs to.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct TextPartOf {
    pub string: usize,
    pub line: usize,
    pub word: usize,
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
    /// Complete text layout input (alignment, case, italic, variable axes, kerning, style ranges,
    /// jitter) preserved even when `shaped` is omitted on intermediate trees.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub layout_input: Option<TextLayoutInput>,
    /// Non-empty when per-unit kinetic typography (`letters`/`words`/`lines`, `stagger`, `scatter`,
    /// `textClip`, `textLoop`, `change-text`, or `counter`) is active.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub units: Vec<RenderTextUnit>,
    /// Optional text-on-path curve specification (`arc`, `wave`, `circle`, `bezier`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub text_path: Option<TextPathSpec>,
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
    /// drawing its clip shows now, read from the side file.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line_art: Option<RenderLineArt>,
    /// Optional stylized 3D/surface material (`extrude`, `chrome`, `glass`, `ink-bleed`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub material: Option<LayerMaterialSpec>,
    /// Optional sandboxed procedural WGSL backdrop preset.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub procedural: Option<ProceduralBackdropSpec>,
    /// Optional monocular depth-map occlusion and depth-driven DOF settings.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub depth_cut: Option<DepthCutSpec>,
    /// The sibling it stands on, for its shadow and reflection there.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub stand: Option<StandSpec>,
    /// The scene's camera leaves it and everything in it alone.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub flat: bool,
    /// The camera of the nested scene this group stands for. What is in the group is then drawn
    /// through it into a picture of its own, in the nested scene's coordinates, and that picture
    /// lies on the group's box.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lens: Option<RenderCamera>,
    /// Where the layer is in the scene's motion, when that is bent.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bent: Option<Bent>,
}

impl RenderNode {
    /// Which step the layer's stepped moves are on: from one to the next it jumps.
    pub fn steps(&self) -> Option<&str> {
        self.extra.get(STEPS_AT)?.as_str()
    }

    /// The layer's box as a card in the scene its camera looks at.
    pub fn card(&self) -> Card {
        let t = &self.transform;
        let [a, b, c, d, e, f] = t.world_matrix.0;
        let (width, height) = (t.width.max(1.0), t.height.max(1.0));
        let mut model = Mat4::from_rows([
            [a, c, 0.0, e],
            [b, d, 0.0, f],
            [0.0, 0.0, 1.0, t.world_z],
            [0.0, 0.0, 0.0, 1.0],
        ]);
        if let Some(tilt) = t.tilt_state.as_ref().filter(|_| t.has_tilt) {
            let middle = t.world_matrix.transform_point(width * 0.5, height * 0.5);
            model = Mat4::translate(middle.x, middle.y, t.world_z)
                .multiply(turn_in_room(tilt))
                .multiply(Mat4::translate(-middle.x, -middle.y, -t.world_z))
                .multiply(model);
        }
        Card {
            model,
            width,
            height,
        }
    }

    fn lay_flat(&mut self) {
        self.flat = true;
        self.children.iter_mut().for_each(Self::lay_flat);
    }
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

/// Evaluated active 2.5D/3D scene camera rig for a frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RenderCamera {
    pub id: String,
    pub state: CameraState,
    /// Which step its stepped moves are on: from one to the next it jumps.
    #[serde(skip)]
    pub steps: Option<String>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub camera: Option<RenderCamera>,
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

    // Cycle check.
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

fn evaluate_media_for(
    layer: &Layer,
    time: f64,
    scene_end: f64,
    design: bool,
) -> Option<RenderMediaState> {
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
        MediaFrameState {
            visible: media_shown(layer, clock, Some(scene_end)),
            ..media_frame_state(layer, clock)
        }
    };
    let sound_time = if matches!(layer.layer_type, LayerType::Video | LayerType::Audio) {
        let clock = if design {
            time
        } else {
            resolve_sound(layer, time)
        };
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
    /// Hidden layers that a program reads: in the tree, not on screen.
    unseen: &'a HashSet<String>,
    /// Layers left out because nothing shows or reads them now, by index.
    asleep: &'a [bool],
    items: &'a [TreeItem<'a>],
    scene: &'a Scene,
    time: f64,
    opts: &'a RenderTreeOptions<'a>,
    reduced_motion: bool,
}

fn repeater_config_for_layer(state: &Layer) -> Option<RepeaterConfig> {
    if !matches!(
        state.layer_type,
        LayerType::Rectangle
            | LayerType::Ellipse
            | LayerType::Star
            | LayerType::Path
            | LayerType::Text
            | LayerType::Group
    ) {
        return None;
    }
    let num = |key: &str, fallback: f64| -> f64 {
        state
            .extra
            .get(key)
            .and_then(Value::as_f64)
            .filter(|v| v.is_finite())
            .unwrap_or(fallback)
    };
    let copies = num("repeatCopies", 1.0);
    if copies <= 1.0 {
        return None;
    }
    let anchor_arr = state.extra.get("repeatAnchor").and_then(Value::as_array);
    let anchor_x = state
        .extra
        .get("repeatAnchorX")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .or_else(|| {
            anchor_arr
                .and_then(|a| a.first())
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
        })
        .unwrap_or(0.0);
    let anchor_y = state
        .extra
        .get("repeatAnchorY")
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .or_else(|| {
            anchor_arr
                .and_then(|a| a.get(1))
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
        })
        .unwrap_or(0.0);
    let end_opacity = state
        .extra
        .get("repeatEndOpacity")
        .or_else(|| state.extra.get("repeatOpacity"))
        .and_then(Value::as_f64)
        .filter(|v| v.is_finite())
        .unwrap_or(1.0);
    Some(RepeaterConfig {
        width: state.width,
        height: state.height,
        copies,
        x: num("repeatX", 0.0),
        y: num("repeatY", 0.0),
        rotation: num("repeatRotation", 0.0),
        scale: num("repeatScale", 1.0),
        anchor_x,
        anchor_y,
        start_opacity: num("repeatStartOpacity", 1.0),
        end_opacity,
    })
}

fn to_kino_unit(u: TextUnit) -> TextUnitMode {
    match u {
        TextUnit::Layer => TextUnitMode::Layer,
        TextUnit::Letters => TextUnitMode::Letters,
        TextUnit::Words => TextUnitMode::Words,
        TextUnit::Lines => TextUnitMode::Lines,
    }
}

fn from_kino_unit(u: TextUnitMode) -> TextUnit {
    match u {
        TextUnitMode::Layer => TextUnit::Layer,
        TextUnitMode::Letters => TextUnit::Letters,
        TextUnitMode::Words => TextUnit::Words,
        TextUnitMode::Lines => TextUnit::Lines,
    }
}

fn text_unit_fineness(u: TextUnit) -> u8 {
    match u {
        TextUnit::Letters => 0,
        TextUnit::Words => 1,
        TextUnit::Lines => 2,
        TextUnit::Layer => 3,
    }
}

fn finer_text_unit(a: TextUnit, b: TextUnit) -> TextUnit {
    if text_unit_fineness(b) < text_unit_fineness(a) {
        b
    } else {
        a
    }
}

fn is_independent_text_op(anim: &kino_schema::TimedAnimation) -> bool {
    anim.text_anchor.is_some()
        || anim.text_clip.is_some()
        || anim.preset.as_ref().and_then(|p| p.text) == Some(true)
}

fn legacy_text_unit_mode(flat: &[Animation]) -> TextUnit {
    for anim in flat {
        if let Animation::In(t) | Animation::Out(t) | Animation::Custom(t) = anim
            && let Some(u) = t.unit
            && u != TextUnit::Layer
        {
            return u;
        }
    }
    TextUnit::Layer
}

/// The smallest pieces any program on the layer moves (`//! dots letters`).
fn program_units(flat: &[Animation]) -> Option<TextUnit> {
    flat.iter()
        .filter_map(|a| match a {
            Animation::Effect(e) if e.effect == crate::PROGRAM_EFFECT => e.code.as_deref(),
            _ => None,
        })
        .filter_map(|code| kino_program::check(code).ok()?.units)
        .map(|units| match units {
            kino_program::Units::Letters => TextUnit::Letters,
            kino_program::Units::Words => TextUnit::Words,
            kino_program::Units::Lines | kino_program::Units::Text => TextUnit::Lines,
        })
        .reduce(finer_text_unit)
}

fn text_animation_mode_for(layer: &Layer, flat: &[Animation]) -> TextUnit {
    let mut mode = legacy_text_unit_mode(flat);
    for anim in flat {
        if let Animation::In(t) | Animation::Out(t) | Animation::Custom(t) = anim
            && is_independent_text_op(t)
        {
            if let Some(u) = t.unit {
                mode = finer_text_unit(mode, u);
            }
            if let Some(a) = t.text_anchor {
                mode = finer_text_unit(mode, a);
            }
        }
    }
    if let Some(ref text_loop) = layer.text_loop {
        mode = finer_text_unit(mode, text_loop_unit(text_loop));
    }
    mode
}

fn convert_schema_easing(spec: &EasingSpec) -> TextEasing {
    match spec {
        EasingSpec::Named(name) => TextEasing::from_name(name).unwrap_or_default(),
        EasingSpec::CubicBezier(pts) => TextEasing::CubicBezier(*pts),
    }
}

fn convert_schema_unit_order(order: SchemaTextUnitOrder) -> KinoTextUnitOrder {
    match order {
        SchemaTextUnitOrder::Forward => KinoTextUnitOrder::Forward,
        SchemaTextUnitOrder::Reverse => KinoTextUnitOrder::Reverse,
        SchemaTextUnitOrder::CenterOut => KinoTextUnitOrder::CenterOut,
        SchemaTextUnitOrder::EdgesIn => KinoTextUnitOrder::EdgesIn,
        SchemaTextUnitOrder::Random => KinoTextUnitOrder::Random,
    }
}

fn parse_text_effect_preset(name: &str) -> TextEffectPreset {
    match name {
        "fade-out" => TextEffectPreset::FadeOut,
        "shrink-out" => TextEffectPreset::ShrinkOut,
        "blur-out" => TextEffectPreset::BlurOut,
        "fade-in" => TextEffectPreset::FadeIn,
        "slide-up" => TextEffectPreset::SlideUp,
        "slide-down" => TextEffectPreset::SlideDown,
        "slide-left" => TextEffectPreset::SlideLeft,
        "slide-right" => TextEffectPreset::SlideRight,
        "grow-in" => TextEffectPreset::GrowIn,
        "blur-in" => TextEffectPreset::BlurIn,
        "rotate-in" => TextEffectPreset::RotateIn,
        _ => TextEffectPreset::FadeIn,
    }
}

fn convert_schema_text_effect(fx: &SchemaTextEffect) -> KinoTextEffect {
    KinoTextEffect {
        preset: parse_text_effect_preset(&fx.preset),
        duration: fx.duration,
        easing: convert_schema_easing(&fx.easing),
        intensity: fx.intensity.unwrap_or(50).min(100) as u8,
        unit: to_kino_unit(fx.unit),
        stagger: fx.stagger,
        order: convert_schema_unit_order(fx.order),
        order_seed: u64::from(fx.order_seed.unwrap_or(1)),
        distance: fx.distance,
        smoothing: fx.smoothing.as_ref().map(convert_schema_easing),
        smoothing_intensity: fx.smoothing_intensity.unwrap_or(50).min(100) as u8,
        range: (fx.range.as_ref()).map_or_else(Vec::new, parse_range_selectors),
    }
}

fn collect_text_timeline_ops(flat: &[Animation]) -> Vec<TextTimelineOp> {
    let mut ops = Vec::new();
    for anim in flat {
        match anim {
            Animation::ChangeText(ct) => {
                ops.push(TextTimelineOp::ChangeText(TextChangeOp {
                    id: ct.id.clone(),
                    start: ct.start,
                    text: ct.text.clone(),
                    overlap: ct.overlap,
                    out: ct.out.as_ref().map(convert_schema_text_effect),
                    into: ct.in_effect.as_ref().map(convert_schema_text_effect),
                    enabled: ct.enabled.unwrap_or(true),
                }));
            }
            Animation::Counter(cnt) => {
                ops.push(TextTimelineOp::Counter(CounterOp {
                    spec: CounterSpec {
                        id: cnt.id.clone(),
                        start: cnt.start,
                        duration: cnt.duration,
                        easing: convert_schema_easing(&cnt.easing),
                        intensity: cnt.intensity.unwrap_or(50).min(100) as u8,
                        from: cnt.from,
                        to: cnt.to,
                        step: cnt.step,
                        enabled: cnt.enabled.unwrap_or(true),
                    },
                    out: cnt.out.as_ref().map(convert_schema_text_effect),
                    into: cnt.in_effect.as_ref().map(convert_schema_text_effect),
                }));
            }
            _ => {}
        }
    }
    ops
}

struct ModeUnitsCache {
    layer: Vec<TextUnitBox>,
    letters: Vec<TextUnitBox>,
    words: Vec<TextUnitBox>,
    lines: Vec<TextUnitBox>,
}

impl ModeUnitsCache {
    fn from_layout(layout: &ShapedText) -> Self {
        Self {
            layer: text_units(layout, TextUnitMode::Layer),
            letters: text_units(layout, TextUnitMode::Letters),
            words: text_units(layout, TextUnitMode::Words),
            lines: text_units(layout, TextUnitMode::Lines),
        }
    }

    fn get(&self, mode: TextUnit) -> &[TextUnitBox] {
        match mode {
            TextUnit::Layer => &self.layer,
            TextUnit::Letters => &self.letters,
            TextUnit::Words => &self.words,
            TextUnit::Lines => &self.lines,
        }
    }
}

fn find_unit_group<'a>(
    units: &'a [TextUnitBox],
    drawing_unit: &TextUnitBox,
    mode: TextUnit,
) -> Option<(usize, usize, &'a TextUnitBox)> {
    if units.is_empty() {
        return None;
    }
    if mode == TextUnit::Layer {
        return Some((0, 1, &units[0]));
    }
    let source_start = drawing_unit.source_utf16_start;
    let mut low = 0usize;
    let mut high = units.len();
    while low < high {
        let mid = (low + high) / 2;
        if units[mid].source_utf16_start <= source_start {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    let idx = low.checked_sub(1)?;
    if source_start >= units[idx].source_utf16_end {
        return None;
    }
    Some((idx, units.len(), &units[idx]))
}

fn containing_coarse_unit(coarse: &[TextUnitBox], source_start: usize) -> usize {
    if coarse.is_empty() {
        return 0;
    }
    let mut low = 0usize;
    let mut high = coarse.len();
    while low < high {
        let mid = (low + high) / 2;
        if coarse[mid].source_utf16_start <= source_start {
            low = mid + 1;
        } else {
            high = mid;
        }
    }
    low.saturating_sub(1)
}

fn scheduled_effect_progress(
    timing: &kino_text::ScheduledEffect,
    unit_index: usize,
    unit_count: usize,
    clock: f64,
) -> f64 {
    let eff = &timing.effect;
    let delay = text_fx_unit_delay(
        eff.stagger,
        eff.order,
        eff.order_seed,
        eff.smoothing.as_ref(),
        eff.smoothing_intensity,
        !eff.range.is_empty(),
        unit_index,
        unit_count,
    );
    let begin = timing.start + delay;
    let duration = if eff.duration.is_finite() {
        eff.duration
    } else {
        0.0
    };
    let progress = if duration <= 0.0 {
        if clock >= begin { 1.0 } else { 0.0 }
    } else {
        ((clock - begin) / duration).clamp(0.0, 1.0)
    };
    let eased = text_easing_at(&eff.easing, progress, eff.intensity);
    if !eff.range.is_empty() {
        text_fx_range_progress(&eff.range, eased, unit_index, unit_count)
    } else {
        eased
    }
}

fn apply_resized_text_box(state: &mut Layer, style: &TextLayoutInput, layout: &ShapedText) {
    let resized = resize_text_box(state.x, state.y, style, layout);
    state.x = resized.x;
    state.y = resized.y;
    state.width = resized.width;
    state.height = resized.height;
}

fn layer_transform_of(state: &Layer) -> LayerTransform {
    LayerTransform {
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
    }
}

struct EvaluatedParentTextUnit {
    text: String,
    glyphs: Vec<ShapedGlyph>,
    parent_matrix: Affine2D,
    width: f64,
    height: f64,
    opacity: f64,
    blur: f64,
    fill: Paint,
    fill_enabled: bool,
    stroke: Paint,
    stroke_width: f64,
    stroke_align: StrokeAlign,
    strokes: Vec<StrokeSpec>,
    parent_clips: Vec<[[f64; 2]; 4]>,
    visible: bool,
    part_of: TextPartOf,
}

#[allow(clippy::too_many_arguments)]
fn evaluate_single_text_unit(
    text_layer: &Layer,
    base_style: &TextLayoutInput,
    base_layout: &ShapedText,
    mode_cache: &ModeUnitsCache,
    drawing_unit: &TextUnitBox,
    legacy_mode: TextUnit,
    clip_units: &[TextUnit],
    scene: &Scene,
    layer_idx: usize,
    time: f64,
    reduced_motion: bool,
    fonts: &FontRegistry,
    in_effect: Option<(&kino_text::ScheduledEffect, usize, usize)>,
    out_effect: Option<(&kino_text::ScheduledEffect, usize, usize)>,
    clock: f64,
) -> Result<EvaluatedParentTextUnit, AnimError> {
    let mut unit_groups = HashMap::with_capacity(4);
    let mut text_unit_bounds = HashMap::with_capacity(4);
    for mode in [
        TextUnit::Layer,
        TextUnit::Letters,
        TextUnit::Words,
        TextUnit::Lines,
    ] {
        if let Some((u_idx, u_cnt, u_box)) =
            find_unit_group(mode_cache.get(mode), drawing_unit, mode)
        {
            unit_groups.insert(
                mode,
                UnitGroupPosition {
                    index: u_idx,
                    count: u_cnt.max(1),
                },
            );
            text_unit_bounds.insert(
                mode,
                BoundingBox {
                    x: u_box.bounds.x,
                    y: u_box.bounds.y,
                    width: u_box.bounds.width,
                    height: u_box.bounds.height,
                },
            );
        }
    }
    let legacy = unit_groups
        .get(&legacy_mode)
        .copied()
        .unwrap_or(UnitGroupPosition { index: 0, count: 1 });
    let ctx = EvalContext {
        unit_index: legacy.index,
        unit_count: legacy.count.max(1),
        unit: (legacy_mode != TextUnit::Layer).then_some(legacy_mode),
        unit_groups: Some(unit_groups),
        text_unit_bounds: Some(text_unit_bounds),
        fonts: Some(fonts),
        scene_end: Some(scene.duration),
    };

    let mut unit_state = evaluate_layer(text_layer, time, &ctx)?;
    crate::evaluate::apply_scene_drift(&mut unit_state, scene, layer_idx, time, reduced_motion);

    let unit_style = layer_to_text_style(&unit_state);
    let owned_layout;
    let active_layout = if &unit_style == base_style && unit_state.text_path == text_layer.text_path
    {
        base_layout
    } else if let Ok(lay) = layout_text_with_path(&unit_style, unit_state.text_path.as_ref(), fonts)
    {
        owned_layout = lay;
        &owned_layout
    } else {
        base_layout
    };
    apply_resized_text_box(&mut unit_state, &unit_style, active_layout);

    if in_effect.is_some() || out_effect.is_some() {
        let mut vis = TextUnitVisualState {
            x: unit_state.x,
            y: unit_state.y,
            scale_x: unit_state.scale_x,
            scale_y: unit_state.scale_y,
            rotation: unit_state.rotation,
            opacity: unit_state.opacity,
            blur: unit_state.blur,
        };
        if let Some((timing, u_idx, u_cnt)) = in_effect {
            let p = scheduled_effect_progress(timing, u_idx, u_cnt, clock);
            vis = apply_text_effect(vis, &timing.effect, 1.0 - p);
        }
        if let Some((timing, u_idx, u_cnt)) = out_effect {
            let p = scheduled_effect_progress(timing, u_idx, u_cnt, clock);
            vis = apply_text_effect(vis, &timing.effect, p);
        }
        unit_state.x = vis.x;
        unit_state.y = vis.y;
        unit_state.scale_x = vis.scale_x;
        unit_state.scale_y = vis.scale_y;
        unit_state.rotation = vis.rotation;
        unit_state.opacity = vis.opacity;
        unit_state.blur = vis.blur;
    }

    let mut parent_clips = Vec::new();
    if !clip_units.is_empty() {
        let resolved_anims = resolve_initial_animations(text_layer, &ctx)?;
        let mut baseline_layer = text_layer.clone();
        baseline_layer.animations = resolved_anims
            .into_iter()
            .filter(|a| {
                a.is_enabled()
                    && !matches!(
                        a,
                        Animation::In(t) | Animation::Out(t) | Animation::Custom(t)
                            if t.text_clip == Some(true)
                    )
            })
            .collect();
        let mut baseline = evaluate_layer(&baseline_layer, time, &ctx)?;
        crate::evaluate::apply_scene_drift(&mut baseline, scene, layer_idx, time, reduced_motion);
        let base_st = layer_to_text_style(&baseline);
        let owned_base_lay;
        let base_lay = if &base_st == base_style && baseline.text_path == text_layer.text_path {
            base_layout
        } else if let Ok(lay) = layout_text_with_path(&base_st, baseline.text_path.as_ref(), fonts)
        {
            owned_base_lay = lay;
            &owned_base_lay
        } else {
            base_layout
        };
        apply_resized_text_box(&mut baseline, &base_st, base_lay);
        let base_mat = layer_matrix(&layer_transform_of(&baseline));
        let owned_base_cache;
        let clip_cache = if &base_st == base_style {
            mode_cache
        } else {
            owned_base_cache = ModeUnitsCache::from_layout(base_lay);
            &owned_base_cache
        };
        for &clip_mode in clip_units {
            if let Some((_, _, grp)) =
                find_unit_group(clip_cache.get(clip_mode), drawing_unit, clip_mode)
            {
                let b = grp.bounds;
                let p0 = apply_affine_point(base_mat, b.x, b.y);
                let p1 = apply_affine_point(base_mat, b.x + b.width, b.y);
                let p2 = apply_affine_point(base_mat, b.x + b.width, b.y + b.height);
                let p3 = apply_affine_point(base_mat, b.x, b.y + b.height);
                parent_clips.push([[p0.x, p0.y], [p1.x, p1.y], [p2.x, p2.y], [p3.x, p3.y]]);
            }
        }
    }

    let glyphs = unit_glyphs(active_layout, drawing_unit);
    let parent_matrix = layer_matrix(&layer_transform_of(&unit_state));

    Ok(EvaluatedParentTextUnit {
        text: drawing_unit.text.clone(),
        glyphs,
        parent_matrix,
        width: unit_state.width,
        height: unit_state.height,
        opacity: unit_state.opacity.clamp(0.0, 1.0),
        blur: unit_state.blur.max(0.0),
        fill: unit_state.fill,
        fill_enabled: unit_state.fill_enabled,
        stroke: unit_state.stroke,
        stroke_width: unit_state.stroke_width,
        stroke_align: unit_state.stroke_align,
        strokes: unit_state.strokes.unwrap_or_default(),
        parent_clips,
        visible: unit_state.visible,
        part_of: TextPartOf {
            string: 0,
            line: drawing_unit.line_index.unwrap_or(0),
            word: containing_coarse_unit(
                mode_cache.get(TextUnit::Words),
                drawing_unit.source_utf16_start,
            ),
        },
    })
}

fn build_per_unit_text(
    layer: &Layer,
    flat: &[Animation],
    scene: &Scene,
    layer_idx: usize,
    time: f64,
    reduced_motion: bool,
    fonts: &FontRegistry,
) -> Result<Vec<EvaluatedParentTextUnit>, AnimError> {
    let legacy_mode = legacy_text_unit_mode(flat);
    let mut base_mode = text_animation_mode_for(layer, flat);
    // A program that takes the text apart needs pieces at least as small as the ones it moves.
    if let Some(units) = program_units(flat) {
        base_mode = finer_text_unit(base_mode, units);
    }
    let clip_units: Vec<TextUnit> = flat
        .iter()
        .filter_map(|a| match a {
            Animation::In(t) | Animation::Out(t) | Animation::Custom(t)
                if t.text_clip == Some(true) =>
            {
                Some(t.unit.unwrap_or(TextUnit::Layer))
            }
            _ => None,
        })
        .collect();

    let timeline_ops = collect_text_timeline_ops(flat);
    let clock = resolve_playback(layer, time).time;
    let mut out = Vec::new();

    if timeline_ops.is_empty() {
        let base_style = layer_to_text_style(layer);
        let Ok(base_layout) = layout_text_with_path(&base_style, layer.text_path.as_ref(), fonts)
        else {
            return Ok(Vec::new());
        };
        let mode_cache = ModeUnitsCache::from_layout(&base_layout);
        let plan_units = mode_cache.get(base_mode);
        for drawing_unit in plan_units {
            let unit = evaluate_single_text_unit(
                layer,
                &base_style,
                &base_layout,
                &mode_cache,
                drawing_unit,
                legacy_mode,
                &clip_units,
                scene,
                layer_idx,
                time,
                reduced_motion,
                fonts,
                None,
                None,
                clock,
            )?;
            out.push(unit);
        }
        return Ok(out);
    }

    let root_style = layer_to_text_style(layer);
    let schedule = text_schedule_at(&root_style, &timeline_ops, clock, Some(fonts));
    for (string, entry) in schedule.into_iter().enumerate() {
        if !is_string_drawn(&entry, clock) {
            continue;
        }
        let mut draw_mode = base_mode;
        if let Some(ref into) = entry.into {
            draw_mode = finer_text_unit(draw_mode, from_kino_unit(into.effect.unit));
        }
        if let Some(ref out_fx) = entry.out {
            draw_mode = finer_text_unit(draw_mode, from_kino_unit(out_fx.effect.unit));
        }

        let mut text_layer = layer.clone();
        if entry.text != layer.text {
            text_layer.text_style_ranges = None;
        }
        text_layer.text = entry.text.clone();
        let str_style = layer_to_text_style(&text_layer);
        let Ok(str_layout) =
            layout_text_with_path(&str_style, text_layer.text_path.as_ref(), fonts)
        else {
            continue;
        };
        let mode_cache = ModeUnitsCache::from_layout(&str_layout);
        let draw_units = mode_cache.get(draw_mode);
        let in_coarse = entry.into.as_ref().and_then(|t| {
            let m = from_kino_unit(t.effect.unit);
            (m != draw_mode && m != TextUnit::Layer).then(|| mode_cache.get(m))
        });
        let out_coarse = entry.out.as_ref().and_then(|t| {
            let m = from_kino_unit(t.effect.unit);
            (m != draw_mode && m != TextUnit::Layer).then(|| mode_cache.get(m))
        });

        for (u_idx, drawing_unit) in draw_units.iter().enumerate() {
            let in_fx = entry.into.as_ref().map(|t| {
                let (idx, cnt) = if t.effect.unit == TextUnitMode::Layer {
                    (0, 1)
                } else if let Some(coarse) = in_coarse {
                    (
                        containing_coarse_unit(coarse, drawing_unit.source_utf16_start),
                        coarse.len().max(1),
                    )
                } else {
                    (u_idx, draw_units.len().max(1))
                };
                (t, idx, cnt)
            });
            let out_fx = entry.out.as_ref().map(|t| {
                let (idx, cnt) = if t.effect.unit == TextUnitMode::Layer {
                    (0, 1)
                } else if let Some(coarse) = out_coarse {
                    (
                        containing_coarse_unit(coarse, drawing_unit.source_utf16_start),
                        coarse.len().max(1),
                    )
                } else {
                    (u_idx, draw_units.len().max(1))
                };
                (t, idx, cnt)
            });

            let mut unit = evaluate_single_text_unit(
                &text_layer,
                &str_style,
                &str_layout,
                &mode_cache,
                drawing_unit,
                legacy_mode,
                &clip_units,
                scene,
                layer_idx,
                time,
                reduced_motion,
                fonts,
                in_fx,
                out_fx,
                clock,
            )?;
            unit.part_of.string = string;
            out.push(unit);
        }
    }
    Ok(out)
}

fn parent_units_bounds(units: &[EvaluatedParentTextUnit]) -> Option<BoundingBox> {
    let mut rects = Vec::new();
    for u in units {
        if !u.visible || u.opacity <= 1e-4 {
            continue;
        }
        let pad = u.blur * 2.5 + u.stroke_width + 2.0;
        for g in &u.glyphs {
            if g.hidden {
                continue;
            }
            let x0 = g.x + g.bounds.x - pad;
            let y0 = g.y + g.bounds.y - pad;
            let x1 = g.x + g.bounds.x + g.bounds.width.max(g.advance) + pad;
            let y1 = g.y + g.bounds.y + g.bounds.height + pad;
            let corners = [
                apply_affine_point(u.parent_matrix, x0, y0),
                apply_affine_point(u.parent_matrix, x1, y0),
                apply_affine_point(u.parent_matrix, x1, y1),
                apply_affine_point(u.parent_matrix, x0, y1),
            ];
            if let Some(e) = box_around(&corners) {
                rects.push(e);
            }
        }
    }
    union_box(&rects).map(sized_box)
}

fn build_node(
    idx: usize,
    bctx: &TreeBuildCtx<'_>,
    parent_world: Affine2D,
    parent_world_z: f64,
    audio_tracks: &mut Vec<RenderAudioTrack>,
) -> Result<RenderNode, AnimError> {
    let items = bctx.items;
    let scene = bctx.scene;
    let time = bctx.time;
    let opts = bctx.opts;
    let layer = items[idx].layer;
    let bent =
        (!opts.design && !layer.time_bends.is_empty()).then(|| resolve_playback(layer, time).scene);
    let moment = bent.map_or(time, |bent| bent.time);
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
            scene_end: Some(scene.duration),
        };
        let mut evaluated = evaluate_layer(layer, time, &ctx)?;
        crate::evaluate::apply_scene_drift(&mut evaluated, scene, idx, moment, bctx.reduced_motion);
        evaluated
    };

    let mut per_unit_text: Option<Vec<EvaluatedParentTextUnit>> = None;
    if state.layer_type == LayerType::Text
        && !opts.design
        && opts.shape_text
        && let Some(reg) = opts.fonts
    {
        let flat = flatten_animations(&layer.animations, true)?;
        let has_changes = flat
            .iter()
            .any(|a| matches!(a, Animation::ChangeText(_) | Animation::Counter(_)));
        let has_clips = flat.iter().any(|a| {
            matches!(
                a,
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t)
                    if t.text_clip == Some(true)
            )
        });
        let anim_mode = text_animation_mode_for(layer, &flat);
        if has_changes || anim_mode != TextUnit::Layer || has_clips {
            let evaluated_units =
                build_per_unit_text(layer, &flat, scene, idx, time, bctx.reduced_motion, reg)?;
            per_unit_text = Some(evaluated_units);
        }
    }

    let reveal = evaluate_reveal_for(&state);

    let (node_tf, node_visible, node_opacity, node_blur, rendered_units) =
        if let Some(parent_units) = per_unit_text {
            let any_visible = layer.visible
                && parent_units
                    .iter()
                    .any(|u| u.visible && u.opacity > 1e-4 && !u.glyphs.is_empty());
            let box_bounds = if reveal.is_some() {
                BoundingBox {
                    x: state.x,
                    y: state.y,
                    width: state.width.max(1.0),
                    height: state.height.max(1.0),
                }
            } else {
                parent_units_bounds(&parent_units).unwrap_or(BoundingBox {
                    x: state.x,
                    y: state.y,
                    width: state.width.max(1.0),
                    height: state.height.max(1.0),
                })
            };
            let ox = box_bounds.x;
            let oy = box_bounds.y;
            let local_tf = LayerTransform {
                x: ox,
                y: oy,
                width: box_bounds.width.max(1.0),
                height: box_bounds.height.max(1.0),
                rotation: 0.0,
                scale_x: 1.0,
                scale_y: 1.0,
                skew_x: 0.0,
                skew_y: 0.0,
                anchor: None,
            };
            let units: Vec<RenderTextUnit> = parent_units
                .into_iter()
                .map(|u| {
                    let [a, b, c, d, e, f] = u.parent_matrix.0;
                    let local_matrix = Affine2D([a, b, c, d, e - ox, f - oy]);
                    let clip_polygons = u
                        .parent_clips
                        .into_iter()
                        .map(|poly| poly.map(|[px, py]| [px - ox, py - oy]))
                        .collect();
                    RenderTextUnit {
                        text: u.text,
                        glyphs: u.glyphs,
                        local_matrix,
                        width: u.width,
                        height: u.height,
                        opacity: u.opacity,
                        blur: u.blur,
                        fill: u.fill,
                        fill_enabled: u.fill_enabled,
                        stroke: u.stroke,
                        stroke_width: u.stroke_width,
                        stroke_align: u.stroke_align,
                        strokes: u.strokes,
                        clip_polygons,
                        visible: u.visible,
                        part_of: u.part_of,
                    }
                })
                .collect();
            (local_tf, any_visible, 1.0, 0.0, units)
        } else {
            let local_tf = layer_transform_of(&state);
            (
                local_tf,
                state.visible,
                state.opacity.clamp(0.0, 1.0),
                state.blur,
                Vec::new(),
            )
        };

    let local_matrix = layer_matrix(&node_tf);
    let world_matrix = parent_world.multiply(local_matrix);
    let local_z = if state.z.is_finite() { state.z } else { 0.0 };
    let world_z = parent_world_z + local_z;

    let tilt = TiltState {
        rotate_x: state.rotate_x.unwrap_or(0.0),
        rotate_y: state.rotate_y.unwrap_or(0.0),
        perspective: state.perspective.unwrap_or(DEFAULT_PERSPECTIVE),
    };
    let tilted = has_tilt(&tilt);
    let tilt_matrix = if tilted {
        let pv = tilt_pivot(node_tf.x, node_tf.y, node_tf.width, node_tf.height);
        Some(tilt_matrix4_around_pivot(&tilt, pv))
    } else {
        None
    };

    let transform = RenderTransform {
        x: node_tf.x,
        y: node_tf.y,
        z: local_z,
        world_z,
        width: node_tf.width,
        height: node_tf.height,
        rotation: node_tf.rotation,
        scale_x: node_tf.scale_x,
        scale_y: node_tf.scale_y,
        skew_x: node_tf.skew_x,
        skew_y: node_tf.skew_y,
        anchor: node_tf.anchor,
        local_matrix,
        world_matrix,
        has_tilt: tilted,
        tilt_state: tilted.then_some(tilt),
        tilt_matrix,
        room: crate::pinned::room_of(&state).map(Box::new),
    };

    let effects = if opts.design {
        Vec::new()
    } else {
        effects_at(layer, time)?
    };
    let effect_preset = state.extra.get("effectPreset").cloned();
    let media = evaluate_media_for(layer, time, scene.duration, opts.design);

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

    let lens = if is_nested_scene(layer) {
        let inside = items[idx].children.iter().map(|&i| items[i].layer);
        let size = (node_tf.width, node_tf.height);
        evaluate_camera(inside, size, time, opts, bctx.reduced_motion)?
    } else {
        None
    };
    let (inner_world, inner_z) = if lens.is_some() {
        (Affine2D::IDENTITY, 0.0)
    } else {
        (world_matrix, world_z)
    };
    let mut children = if !items[idx].children.is_empty() {
        let mask_group = if state.is_mask_group {
            Some(layer)
        } else {
            None
        };
        build_siblings(
            &items[idx].children,
            bctx,
            inner_world,
            inner_z,
            mask_group,
            audio_tracks,
        )?
    } else {
        Vec::new()
    };
    // The nested scene's background lies behind its place, wherever the camera looks.
    if lens.is_some()
        && let Some(back) = (children.iter_mut())
            .find(|c| c.extra.get("componentBackground") == Some(&Value::Bool(true)))
    {
        back.lay_flat();
    }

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
            let layout_input = layer_to_text_style(&state);
            let shaped = if opts.shape_text && rendered_units.is_empty() {
                opts.fonts.and_then(|reg| {
                    layout_text_with_path(&layout_input, state.text_path.as_ref(), reg).ok()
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
                layout_input: Some(layout_input),
                units: rendered_units,
                text_path: state.text_path.clone(),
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
        LayerType::Component | LayerType::Camera => RenderNodeKind::Component,
    };

    let world_bounds = if state.layer_type == LayerType::Audio || !node_visible {
        None
    } else if let Some(rep_cfg) = repeater_config_for_layer(&state) {
        let local_b = repeat_bounds(
            BoundingBox {
                x: 0.0,
                y: 0.0,
                width: node_tf.width,
                height: node_tf.height,
            },
            &rep_cfg,
        );
        let corners = [
            apply_affine_point(world_matrix, local_b.x, local_b.y),
            apply_affine_point(world_matrix, local_b.x + local_b.width, local_b.y),
            apply_affine_point(
                world_matrix,
                local_b.x + local_b.width,
                local_b.y + local_b.height,
            ),
            apply_affine_point(world_matrix, local_b.x, local_b.y + local_b.height),
        ];
        let mut rects = Vec::new();
        if let Some(e) = box_around(&corners) {
            rects.push(e);
        }
        for child in &children {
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
    } else {
        compute_world_bounds(
            node_tf.width,
            node_tf.height,
            world_matrix,
            transform.tilt_state.as_ref(),
            node_tf.x,
            node_tf.y,
            if lens.is_some() { &[] } else { &children },
        )
    };

    let material = state.material_spec();
    let procedural = state.procedural.clone();
    let depth_cut = state.depth_cut.clone();
    let stand = state.stand.clone();

    let mut node = RenderNode {
        id: state.id,
        name: state.name,
        layer_type: state.layer_type,
        visible: node_visible,
        opacity: node_opacity,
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
        blur: node_blur,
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
            moment,
        ),
        line_art: if opts.design {
            None
        } else {
            line_art_for(layer, items, time)
        },
        material,
        procedural,
        depth_cut,
        stand,
        flat: false,
        lens,
        bent,
    };
    if layer.flat {
        node.lay_flat();
    }
    Ok(node)
}

/// A boiling rough edge (`roughenBoil`, steps a second) draws a new seed each step; the step
/// goes into the node so the rasterizer, which has no clock, draws it and its cache tells the
/// steps apart.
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

/// The nodes of some siblings: those on screen, then the hidden ones that a program reads.
fn build_siblings(
    indices: &[usize],
    bctx: &TreeBuildCtx<'_>,
    parent_world: Affine2D,
    parent_world_z: f64,
    mask_group: Option<&Layer>,
    audio_tracks: &mut Vec<RenderAudioTrack>,
) -> Result<Vec<RenderNode>, AnimError> {
    let mut nodes = build_shown(
        indices,
        bctx,
        parent_world,
        parent_world_z,
        mask_group,
        audio_tracks,
    )?;
    if bctx.unseen.is_empty() {
        return Ok(nodes);
    }
    for &idx in indices {
        if bctx.unseen.contains(&bctx.items[idx].layer.id) {
            // Nobody hears what is in it either.
            let mut unheard = Vec::new();
            let mut node = build_node(idx, bctx, parent_world, parent_world_z, &mut unheard)?;
            node.visible = false;
            node.world_bounds = None;
            nodes.push(node);
        }
    }
    Ok(nodes)
}

/// Resolves sibling paint order, mask groups, and adjacent sibling masks.
fn build_shown(
    indices: &[usize],
    bctx: &TreeBuildCtx<'_>,
    parent_world: Affine2D,
    parent_world_z: f64,
    mask_group: Option<&Layer>,
    audio_tracks: &mut Vec<RenderAudioTrack>,
) -> Result<Vec<RenderNode>, AnimError> {
    let items = bctx.items;
    let time = bctx.time;
    let opts = bctx.opts;
    let shown = |i: usize| items[i].layer.visible && !bctx.unseen.contains(&items[i].layer.id);
    if let Some(group_layer) = mask_group
        && let Some(pos) = indices.iter().position(|&i| items[i].layer.is_mask)
    {
        let mask_idx = indices[pos];
        let mask_layer = items[mask_idx].layer;
        if shown(mask_idx) {
            if mask_switched_off(mask_layer, time, opts.design) {
                let rest: Vec<usize> = indices
                    .iter()
                    .enumerate()
                    .filter(|&(i, _)| i != pos)
                    .map(|(_, &idx)| idx)
                    .collect();
                return build_shown(
                    &rest,
                    bctx,
                    parent_world,
                    parent_world_z,
                    None,
                    audio_tracks,
                );
            }
            let mut below = build_shown(
                &indices[..pos],
                bctx,
                parent_world,
                parent_world_z,
                None,
                audio_tracks,
            )?;
            let above_indices = &indices[pos + 1..];
            if !above_indices.iter().any(|&i| shown(i)) {
                return Ok(below);
            }
            let (invert, mode) = mask_style(mask_layer, Some(group_layer));
            let mask_node = build_node(mask_idx, bctx, parent_world, parent_world_z, audio_tracks)?;
            let masked_children = build_shown(
                above_indices,
                bctx,
                parent_world,
                parent_world_z,
                None,
                audio_tracks,
            )?;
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
                    z: 0.0,
                    world_z: parent_world_z,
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
                    room: None,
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
                material: None,
                procedural: None,
                depth_cut: None,
                stand: None,
                flat: group_layer.flat,
                lens: None,
                bent: None,
            };
            below.push(wrapper);
            return Ok(below);
        }
    }

    let visible_indices: Vec<usize> = indices.iter().copied().filter(|&i| shown(i)).collect();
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
            let mut target_node =
                build_node(target_idx, bctx, parent_world, parent_world_z, audio_tracks)?;
            if !mask_switched_off(layer, time, opts.design) {
                let (invert, mode) = mask_style(layer, None);
                let mask_node = build_node(idx, bctx, parent_world, parent_world_z, audio_tracks)?;
                target_node.mask = Some(RenderMask {
                    mask_node: Box::new(mask_node),
                    mode,
                    invert,
                });
            }
            output.push(target_node);
            continue;
        }
        if bctx.asleep.get(idx) == Some(&true) {
            i += 1;
            continue;
        }
        output.push(build_node(
            idx,
            bctx,
            parent_world,
            parent_world_z,
            audio_tracks,
        )?);
        i += 1;
    }
    Ok(output)
}

/// Whether the layer came out of a nested scene.
fn in_component(layer: &Layer) -> bool {
    layer.extra.contains_key("componentOwnerId")
}

/// Whether the expanded layer is the group that a nested scene became.
pub fn is_nested_scene(layer: &Layer) -> bool {
    layer.extra.contains_key("componentSourceSceneId")
}

/// Evaluates the scene's own active `LayerType::Camera` rig at `time`, if one is visible.
fn evaluate_scene_camera(
    scene: &Scene,
    time: f64,
    opts: &RenderTreeOptions<'_>,
    reduced_motion: bool,
) -> Result<Option<RenderCamera>, AnimError> {
    let own = scene.layers.iter().filter(|l| !in_component(l));
    evaluate_camera(own, (scene.width, scene.height), time, opts, reduced_motion)
}

/// The first camera of `layers` that shows at `time`, looking at a scene of `width` x `height`.
fn evaluate_camera<'l>(
    layers: impl Iterator<Item = &'l Layer>,
    (width, height): (f64, f64),
    time: f64,
    opts: &RenderTreeOptions<'_>,
    reduced_motion: bool,
) -> Result<Option<RenderCamera>, AnimError> {
    let ctx = EvalContext {
        unit_index: 0,
        unit_count: 1,
        unit: None,
        unit_groups: None,
        text_unit_bounds: None,
        fonts: opts.fonts,
        scene_end: None,
    };
    for layer in layers {
        if layer.layer_type != LayerType::Camera || !layer.visible {
            continue;
        }
        // A film of many shots has a camera each: only the one that shows is worked out.
        if !opts.design && !crate::evaluate::layer_shows(layer, time, ctx.scene_end)? {
            continue;
        }
        let evaluated = if opts.design {
            crate::evaluate::effective_box_style(layer)
        } else {
            evaluate_layer(layer, time, &ctx)?
        };
        if !evaluated.visible {
            continue;
        }
        let spec = evaluated.camera.unwrap_or_default();
        let [pan, tilt, roll] = camera_turn(&TiltState {
            rotate_x: evaluated.rotate_x.unwrap_or(0.0),
            rotate_y: evaluated.rotate_y.unwrap_or(0.0),
            ..TiltState::default()
        });
        let mut cam_state = CameraState {
            x: if evaluated.x.is_finite() {
                evaluated.x
            } else {
                0.0
            },
            y: if evaluated.y.is_finite() {
                evaluated.y
            } else {
                0.0
            },
            z: if evaluated.z.is_finite() {
                evaluated.z
            } else {
                0.0
            },
            pan_deg: spec.pan_deg + pan,
            tilt_deg: spec.tilt_deg + tilt,
            roll_deg: spec.roll_deg
                + roll
                + if evaluated.rotation.is_finite() {
                    evaluated.rotation
                } else {
                    0.0
                },
            fov_deg: spec.fov_deg,
            focal_length_mm: spec.focal_length_mm,
            focus_distance: spec.focus_distance,
            aperture_fstop: spec.aperture_fstop,
            dof_strength: spec.dof_strength,
            handheld_shake: spec.handheld_shake,
            handheld_freq_hz: spec.handheld_freq_hz,
            laid: None,
        };
        if !opts.design && !reduced_motion && cam_state.handheld_shake > 0.0 {
            let at = resolve_playback(layer, time).scene.time;
            cam_state = camera_with_handheld(cam_state, at, width, height);
        }
        let steps = evaluated.extra.get(STEPS_AT).and_then(Value::as_str);
        return Ok(Some(RenderCamera {
            steps: steps.map(str::to_string),
            id: evaluated.id,
            state: cam_state,
        }));
    }
    Ok(None)
}

/// Where the scene's camera is at `time` and how it looks, when a camera layer shows then.
pub fn scene_camera(
    scene: &Scene,
    time: f64,
    fonts: Option<&FontRegistry>,
) -> Result<Option<CameraState>, AnimError> {
    let opts = RenderTreeOptions {
        fonts,
        ..RenderTreeOptions::render_default()
    };
    Ok(evaluate_scene_camera(scene, time, &opts, false)?.map(|camera| camera.state))
}

/// The same for a nested scene of `size`, whose expanded `layers` have the camera among them.
pub fn nested_camera<'l>(
    layers: impl Iterator<Item = &'l Layer>,
    size: (f64, f64),
    time: f64,
    fonts: Option<&FontRegistry>,
) -> Result<Option<CameraState>, AnimError> {
    let opts = RenderTreeOptions {
        fonts,
        ..RenderTreeOptions::render_default()
    };
    Ok(evaluate_camera(layers, size, time, &opts, false)?.map(|camera| camera.state))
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
    let ready = ReadyScene::of(document, scene_id, opts, reduced_motion)?;
    ready.tree(time, opts)
}

/// A scene with everything done that is the same at every moment: components put in, the finish
/// laid on. Make one to build the trees of many moments.
pub struct ReadyScene {
    drawn: Scene,
    unseen: HashSet<String>,
    reduced_motion: bool,
    /// For each layer when it shows, or nothing for one that is in every picture.
    naps: OnceCell<Vec<Option<Nap>>>,
}

/// What decides when a layer that can be left out of a picture shows.
struct Nap {
    ops: Vec<OrderedVisibilityOp>,
    /// Letters with times of their own can stay after the layer hides.
    letters: bool,
}

impl ReadyScene {
    pub fn of(
        document: &Document,
        scene_id: &str,
        opts: &RenderTreeOptions<'_>,
        reduced_motion: bool,
    ) -> Result<Self, AnimError> {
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
        Ok(Self::of_expanded(expanded, opts, reduced_motion))
    }

    fn of_expanded(scene: Scene, opts: &RenderTreeOptions<'_>, reduced_motion: bool) -> Self {
        let mut drawn = if !opts.design && opts.include_finish {
            with_scene_finish(&scene)
        } else {
            scene
        };
        if reduced_motion {
            for layer in &mut drawn.layers {
                hold_programs(&mut layer.animations);
            }
        }
        let unseen = take_marks(&mut drawn.layers);
        Self {
            drawn,
            unseen,
            reduced_motion,
            naps: OnceCell::new(),
        }
    }

    /// The same scene with its motion as written, for what a program remembers or looks back at:
    /// `None` when nothing bends its time.
    pub fn unbent(&self) -> Option<Self> {
        let bends = |l: &Layer| !l.time_bends.is_empty();
        if self.drawn.time_bend.is_none() && !self.drawn.layers.iter().any(bends) {
            return None;
        }
        let mut drawn = self.drawn.clone();
        drawn.time_bend = None;
        for layer in &mut drawn.layers {
            layer.time_bends.clear();
        }
        Some(Self {
            drawn,
            unseen: self.unseen.clone(),
            reduced_motion: self.reduced_motion,
            naps: OnceCell::new(),
        })
    }

    /// The layers with nothing in them that no program and no mask needs: a picture can do without
    /// them while they do not show.
    fn naps(&self) -> &[Option<Nap>] {
        self.naps.get_or_init(|| {
            let layers = &self.drawn.layers;
            let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
            let read = Read::of(layers, &by_id);
            let parents: HashSet<&str> = layers
                .iter()
                .filter_map(|l| l.parent_id.as_deref())
                .collect();
            let nap = |layer: &Layer| {
                if layer.is_mask
                    || parents.contains(layer.id.as_str())
                    || read.needs(layer, &by_id)
                    || self.unseen.contains(&layer.id)
                {
                    return None;
                }
                let own = enabled_animations(&layer.animations).ok()?;
                // A program can read its own layer at any other time.
                let programs = own
                    .iter()
                    .any(|a| matches!(a, Animation::Effect(fx) if fx.code.is_some()));
                (!programs).then(|| Nap {
                    ops: ordered_visibility_operations(&own),
                    letters: layer.layer_type == LayerType::Text,
                })
            };
            layers.iter().map(nap).collect()
        })
    }

    /// The scene at `time` for drawing: without the layers that do not show within `near` seconds
    /// of it. In a film of many shots that is nearly all of them.
    pub fn picture(
        &self,
        time: f64,
        near: f64,
        opts: &RenderTreeOptions<'_>,
    ) -> Result<RenderTree, AnimError> {
        if opts.design {
            return self.tree(time, opts);
        }
        let end = Some(self.drawn.duration);
        let sleeps = |(layer, nap): (&Layer, &Option<Nap>)| {
            nap.as_ref().is_some_and(|nap| {
                ![time, time - near, time + near].into_iter().any(|at| {
                    let playback = resolve_playback(layer, at);
                    playback.visible
                        && (nap.letters
                            || media_shown(layer, playback.time, end)
                                && shown_by(&nap.ops, playback.time))
                })
            })
        };
        let asleep: Vec<bool> = (self.drawn.layers.iter().zip(self.naps()))
            .map(sleeps)
            .collect();
        self.build(time, opts, &asleep)
    }

    /// The scene at `time`. `opts` are the ones it was made ready with.
    pub fn tree(&self, time: f64, opts: &RenderTreeOptions<'_>) -> Result<RenderTree, AnimError> {
        self.build(time, opts, &[])
    }

    fn build(
        &self,
        time: f64,
        opts: &RenderTreeOptions<'_>,
        asleep: &[bool],
    ) -> Result<RenderTree, AnimError> {
        let (drawn, reduced_motion) = (&self.drawn, self.reduced_motion);
        let background = background_paint_at(drawn, time, opts.design)?;
        let (items, roots) = build_layer_hierarchy(&drawn.layers)?;
        let mut audio_tracks = Vec::new();
        let bctx = TreeBuildCtx {
            unseen: &self.unseen,
            asleep,
            items: &items,
            scene: drawn,
            time,
            opts,
            reduced_motion,
        };
        let camera = evaluate_scene_camera(drawn, time, opts, reduced_motion)?;
        let nodes = build_siblings(
            &roots,
            &bctx,
            Affine2D::IDENTITY,
            0.0,
            None,
            &mut audio_tracks,
        )?;
        Ok(RenderTree {
            scene_id: drawn.id.clone(),
            scene_name: drawn.name.clone(),
            time,
            width: drawn.width,
            height: drawn.height,
            duration: drawn.duration,
            background,
            finish: drawn.finish.clone(),
            letterbox_ratio: drawn.letterbox,
            letterbox_bar_px: letterbox_bar(drawn.width, drawn.height, drawn.letterbox),
            shutter_angle: drawn.shutter_angle,
            camera,
            nodes,
            audio_tracks,
        })
    }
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
    ReadyScene::of_expanded(scene.clone(), opts, reduced_motion).tree(time, opts)
}
