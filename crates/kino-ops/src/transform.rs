//! Alignment, multi-layer transforms, multi-layer editing, selection picking, animation shifts,
//! and preset-carrying geometry moves.
//!
//! Ports `engine/animationShift.js`, `engine/arrange.js`, `engine/selection.js`,
//! `engine/multiTransform.js`, `engine/multiEdit.js`, and `engine/presetMove.js`.

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_anim::{
    box_style_patch, effective_box_style, has_media_play, is_component_background, preset_values,
};
use kino_geom::{Affine2D, BoundingBox, Point, RectEdges, box_around, sized_box, union_box};
use kino_schema::{
    Animation, Document, Layer, LayerType, MAX_COORDINATE, MotionPath, Scene, TextResize,
    create_layer_with_id,
};
use kino_text::FontRegistry;
use serde_json::{Map, Value};

use crate::OpsError;
use crate::components::play_field_patch;
use crate::grouping::{
    ancestors_of, is_effectively_locked, layer_matrix_of, paint_order, parent_matrix_of,
    reparent_layer, resize_group, stretch_layer_by, with_drawn_box, world_matrix_of,
};
use crate::helpers::{
    apply_json_patch_to_layer, patch_text_layer, resize_text_layer_schema, script_patch,
};
use crate::merge::same_json_value;

const MIN_MOVE: f64 = 1e-6;

fn round6(value: f64) -> f64 {
    let v = (value * 1e6).round() / 1e6;
    if v == 0.0 { 0.0 } else { v }
}

// ---------------------------------------------------------------------------
// Animation shift & carry (`engine/animationShift.js`)
// ---------------------------------------------------------------------------

/// Shift `x` and `y` in one animation value map (`from`/`to`/keyframe `value`).
pub fn shift_values(values: &BTreeMap<String, Value>, dx: f64, dy: f64) -> BTreeMap<String, Value> {
    let mut out = values.clone();
    if let Some(vx) = values.get("x").and_then(Value::as_f64) {
        out.insert("x".to_string(), Value::from(round6(vx + dx)));
    }
    if let Some(vy) = values.get("y").and_then(Value::as_f64) {
        out.insert("y".to_string(), Value::from(round6(vy + dy)));
    }
    out
}

/// Shift absolute `x` and `y` endpoints, keys, and motion paths of `animation` by `(dx, dy)`.
pub fn shift_animation(animation: &Animation, dx: f64, dy: f64) -> Animation {
    if dx == 0.0 && dy == 0.0 {
        return animation.clone();
    }
    match animation {
        Animation::Composed(comp) => {
            let mut next = comp.clone();
            next.animations = comp
                .animations
                .iter()
                .map(|c| shift_animation(c, dx, dy))
                .collect();
            Animation::Composed(next)
        }
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            let mut next = t.clone();
            next.from = shift_values(&t.from, dx, dy);
            next.to = shift_values(&t.to, dx, dy);
            if let Some(ref mp) = t.motion_path {
                let mut shifted_mp = mp.clone();
                for pt in &mut shifted_mp.points {
                    pt.x = round6(pt.x + dx);
                    pt.y = round6(pt.y + dy);
                }
                next.motion_path = Some(shifted_mp);
            }
            if let Some(ref keys) = t.keys {
                next.keys = Some(
                    keys.iter()
                        .map(|k| {
                            let mut kc = k.clone();
                            kc.value = shift_values(&k.value, dx, dy);
                            kc
                        })
                        .collect(),
                );
            }
            match animation {
                Animation::In(_) => Animation::In(next),
                Animation::Out(_) => Animation::Out(next),
                Animation::Custom(_) => Animation::Custom(next),
                _ => unreachable!(),
            }
        }
        other => other.clone(),
    }
}

/// Carry a layer's animations through a change from `before` to `after` with parent-space linear
/// transform `[a, b, c, d]` (`engine/animationShift.js carryAnimations`).
pub fn carry_animations(
    animations: &[Animation],
    before: &Layer,
    after: &Layer,
    linear: [f64; 4],
) -> Vec<Animation> {
    let tiny = |v: f64| if v.abs() < 1e-10 { 0.0 } else { v };
    let [a, b, c, d] = [
        tiny(linear[0]),
        tiny(linear[1]),
        tiny(linear[2]),
        tiny(linear[3]),
    ];
    let straight = b == 0.0 && c == 0.0;
    let quarter = a == 0.0 && d == 0.0;

    let place = |px: f64, py: f64| -> (f64, f64) {
        let across = px - before.x;
        let down = py - before.y;
        (
            round6(after.x + a * across + c * down),
            round6(after.y + b * across + d * down),
        )
    };
    let vector = |vx: f64, vy: f64| -> (f64, f64) { (a * vx + c * vy, b * vx + d * vy) };

    let mut growth: HashMap<&str, f64> = HashMap::new();
    for (key, was, now) in [
        ("width", before.width, after.width),
        ("height", before.height, after.height),
        ("scaleX", before.scale_x, after.scale_x),
        ("scaleY", before.scale_y, after.scale_y),
    ] {
        if was != 0.0 && (was - now).abs() > 1e-12 {
            growth.insert(key, now / was);
        }
    }
    let turn = after.rotation - before.rotation;

    let map_side = |side: &BTreeMap<String, Value>| -> BTreeMap<String, Value> {
        let mut next = side.clone();
        let has_x = side.get("x").and_then(Value::as_f64);
        let has_y = side.get("y").and_then(Value::as_f64);
        if has_x.is_some() || has_y.is_some() {
            let (mx, my) = place(has_x.unwrap_or(before.x), has_y.unwrap_or(before.y));
            next.remove("x");
            next.remove("y");
            let keep_x = if straight {
                has_x.is_some()
            } else if quarter {
                has_y.is_some()
            } else {
                true
            };
            let keep_y = if straight {
                has_y.is_some()
            } else if quarter {
                has_x.is_some()
            } else {
                true
            };
            if keep_x {
                next.insert("x".to_string(), Value::from(mx));
            }
            if keep_y {
                next.insert("y".to_string(), Value::from(my));
            }
        }
        for (&key, &times) in &growth {
            if let Some(v) = side.get(key).and_then(Value::as_f64) {
                next.insert(key.to_string(), Value::from(round6(v * times)));
            }
        }
        if turn != 0.0
            && let Some(v) = side.get("rotation").and_then(Value::as_f64)
        {
            next.insert("rotation".to_string(), Value::from(round6(v + turn)));
        }
        next
    };

    type MapSideFn<'a> = dyn Fn(&BTreeMap<String, Value>) -> BTreeMap<String, Value> + 'a;

    fn carry_one(
        anim: &Animation,
        turn: f64,
        place: &dyn Fn(f64, f64) -> (f64, f64),
        vector: &dyn Fn(f64, f64) -> (f64, f64),
        map_side: &MapSideFn<'_>,
    ) -> Animation {
        match anim {
            Animation::Composed(comp) => {
                let mut next = comp.clone();
                next.animations = comp
                    .animations
                    .iter()
                    .map(|c| carry_one(c, turn, place, vector, map_side))
                    .collect();
                Animation::Composed(next)
            }
            Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                let mut next = t.clone();
                next.from = map_side(&t.from);
                next.to = map_side(&t.to);
                if let Some(ref mp) = t.motion_path {
                    let mut mapped: MotionPath = mp.clone();
                    for pt in &mut mapped.points {
                        let (px, py) = place(pt.x, pt.y);
                        let (ix, iy) = vector(pt.in_handle.x, pt.in_handle.y);
                        let (ox, oy) = vector(pt.out_handle.x, pt.out_handle.y);
                        pt.x = px;
                        pt.y = py;
                        pt.in_handle.x = ix;
                        pt.in_handle.y = iy;
                        pt.out_handle.x = ox;
                        pt.out_handle.y = oy;
                    }
                    if mapped.align_to_path && turn != 0.0 {
                        let off = round6(mp.alignment_offset.unwrap_or(0.0) - turn);
                        mapped.alignment_offset = if off == 0.0 { None } else { Some(off) };
                    }
                    next.motion_path = Some(mapped);
                }
                if let Some(ref keys) = t.keys {
                    next.keys = Some(
                        keys.iter()
                            .map(|k| {
                                let mut kc = k.clone();
                                kc.value = map_side(&k.value);
                                kc
                            })
                            .collect(),
                    );
                }
                match anim {
                    Animation::In(_) => Animation::In(next),
                    Animation::Out(_) => Animation::Out(next),
                    Animation::Custom(_) => Animation::Custom(next),
                    _ => unreachable!(),
                }
            }
            other => other.clone(),
        }
    }

    animations
        .iter()
        .map(|a| carry_one(a, turn, &place, &vector, &map_side))
        .collect()
}

// ---------------------------------------------------------------------------
// Alignment (`engine/arrange.js`)
// ---------------------------------------------------------------------------

/// Supported alignment action IDs.
pub const ALIGNMENT_IDS: &[&str] = &["left", "center", "right", "top", "middle", "bottom"];

/// Alignment frame reference kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AlignmentReference {
    Scene,
    Group,
    Selection,
}

/// Alignment frame returned by `alignment_frame`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct AlignmentFrame {
    pub reference: AlignmentReference,
    pub edges: RectEdges,
}

/// The layers an alignment moves, in scene order (drops audio and layers with selected ancestors).
pub fn alignment_targets<'a>(layers: &'a [Layer], layer_ids: &[String]) -> Vec<&'a Layer> {
    let selected: HashSet<&str> = layer_ids.iter().map(String::as_str).collect();
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    layers
        .iter()
        .filter(|l| {
            selected.contains(l.id.as_str())
                && l.layer_type != LayerType::Audio
                && !ancestors_of(l, &by_id)
                    .iter()
                    .any(|a| selected.contains(a.id.as_str()))
        })
        .collect()
}

/// Drawn geometry of a layer (resizes auto-sized text and resolves component source dimensions).
pub fn geometry_of(layer: &Layer, scenes: &[Scene], fonts: Option<&FontRegistry>) -> Layer {
    if layer.layer_type == LayerType::Text {
        return resize_text_layer_schema(layer, fonts);
    }
    if layer.layer_type == LayerType::Component
        && let Some(cid) = layer.component_scene_id.as_deref()
        && let Some(src) = scenes.iter().find(|s| s.id == cid)
    {
        let mut copy = layer.clone();
        copy.width = src.width;
        copy.height = src.height;
        return copy;
    }
    layer.clone()
}

/// A layer's axis-aligned bounding box in scene pixels (`engine/arrange.js layerWorldBox`).
pub fn layer_world_box(
    layer: &Layer,
    layers: &[Layer],
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
) -> RectEdges {
    let geom = geometry_of(layer, scenes, fonts);
    let mat = world_matrix_of(&geom, layers);
    let corners = [
        mat.transform_point(0.0, 0.0),
        mat.transform_point(geom.width, 0.0),
        mat.transform_point(0.0, geom.height),
        mat.transform_point(geom.width, geom.height),
    ];
    box_around(&corners).unwrap_or(RectEdges {
        left: 0.0,
        top: 0.0,
        right: 0.0,
        bottom: 0.0,
    })
}

/// What the selected layers line up with (`engine/arrange.js alignmentReference`).
pub fn alignment_reference(layers: &[Layer], layer_ids: &[String]) -> Option<AlignmentReference> {
    let targets = alignment_targets(layers, layer_ids);
    if targets.is_empty() {
        return None;
    }
    if targets.len() > 1 {
        return Some(AlignmentReference::Selection);
    }
    if targets[0]
        .parent_id
        .as_deref()
        .is_some_and(|pid| layers.iter().any(|l| l.id == pid))
    {
        Some(AlignmentReference::Group)
    } else {
        Some(AlignmentReference::Scene)
    }
}

/// Alignment reference frame (`engine/arrange.js alignmentFrame`).
pub fn alignment_frame(
    scene: &Scene,
    layer_ids: &[String],
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
) -> Option<AlignmentFrame> {
    let targets = alignment_targets(&scene.layers, layer_ids);
    let reference = alignment_reference(&scene.layers, layer_ids)?;
    let edges = match reference {
        AlignmentReference::Selection => {
            let boxes: Vec<RectEdges> = targets
                .iter()
                .map(|l| layer_world_box(l, &scene.layers, scenes, fonts))
                .collect();
            union_box(&boxes)?
        }
        AlignmentReference::Group => {
            let pid = targets[0].parent_id.as_deref()?;
            let parent = scene.layers.iter().find(|l| l.id == pid)?;
            layer_world_box(parent, &scene.layers, scenes, fonts)
        }
        AlignmentReference::Scene => RectEdges {
            left: 0.0,
            top: 0.0,
            right: scene.width,
            bottom: scene.height,
        },
    };
    Some(AlignmentFrame { reference, edges })
}

/// Distance in scene pixels along the alignment axis (`engine/arrange.js alignmentDistance`).
pub fn alignment_distance(
    edges: RectEdges,
    frame: RectEdges,
    align: &str,
) -> Result<(f64, f64), OpsError> {
    match align {
        "left" => Ok((frame.left - edges.left, 0.0)),
        "center" => Ok((
            (frame.left + frame.right) / 2.0 - (edges.left + edges.right) / 2.0,
            0.0,
        )),
        "right" => Ok((frame.right - edges.right, 0.0)),
        "top" => Ok((0.0, frame.top - edges.top)),
        "middle" => Ok((
            0.0,
            (frame.top + frame.bottom) / 2.0 - (edges.top + edges.bottom) / 2.0,
        )),
        "bottom" => Ok((0.0, frame.bottom - edges.bottom)),
        other => Err(OpsError::Operation(format!(
            "Unknown alignment \"{other}\". Use {}.",
            ALIGNMENT_IDS.join(", ")
        ))),
    }
}

/// Move a layer and its position animations by `(dx, dy)` scene pixels (`engine/arrange.js`).
pub fn move_layer_by_world_delta(
    layer: &Layer,
    layers: &[Layer],
    dx: f64,
    dy: f64,
) -> Result<Option<Layer>, OpsError> {
    let Some(to_parent) = parent_matrix_of(layer, layers).inverse() else {
        return Ok(None);
    };
    let m = to_parent.0;
    let local_x = m[0] * dx + m[2] * dy;
    let local_y = m[1] * dx + m[3] * dy;
    if local_x.abs() < MIN_MOVE && local_y.abs() < MIN_MOVE {
        return Ok(None);
    }
    let check_pos = |val: f64| -> Result<f64, OpsError> {
        let r = round6(val);
        if !r.is_finite() || r.abs() > MAX_COORDINATE {
            let name = if layer.name.is_empty() {
                &layer.id
            } else {
                &layer.name
            };
            return Err(OpsError::Operation(format!(
                "Aligning would move \u{201C}{name}\u{201D} outside the supported position range."
            )));
        }
        Ok(r)
    };
    let mut moved = layer.clone();
    moved.x = check_pos(layer.x + local_x)?;
    moved.y = check_pos(layer.y + local_y)?;
    moved.animations = layer
        .animations
        .iter()
        .map(|a| shift_animation(a, local_x, local_y))
        .collect();
    Ok(Some(moved))
}

/// Align the selected layers of `scene` and return the updated layer copies (`engine/arrange.js`).
pub fn align_layers(
    scene: &Scene,
    layer_ids: &[String],
    align: &str,
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
) -> Result<Vec<Layer>, OpsError> {
    if !ALIGNMENT_IDS.contains(&align) {
        return Err(OpsError::Operation(format!(
            "Unknown alignment \"{align}\". Use {}.",
            ALIGNMENT_IDS.join(", ")
        )));
    }
    let Some(frame) = alignment_frame(scene, layer_ids, scenes, fonts) else {
        return Ok(Vec::new());
    };
    let mut moves = Vec::new();
    for layer in alignment_targets(&scene.layers, layer_ids) {
        let edges = layer_world_box(layer, &scene.layers, scenes, fonts);
        let (dx, dy) = alignment_distance(edges, frame.edges, align)?;
        if let Some(moved) = move_layer_by_world_delta(layer, &scene.layers, dx, dy)? {
            moves.push(moved);
        }
    }
    Ok(moves)
}

// ---------------------------------------------------------------------------
// Selection picking & layer quads (`engine/selection.js`)
// ---------------------------------------------------------------------------

/// Ancestor group IDs around `id`, nearest first (`engine/selection.js ancestorIds`).
pub fn ancestor_ids(layers: &[Layer], id: &str) -> Vec<String> {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let Some(layer) = by_id.get(id).copied() else {
        return Vec::new();
    };
    ancestors_of(layer, &by_id)
        .into_iter()
        .map(|a| a.id.clone())
        .collect()
}

fn selectable_on_canvas(by_id: &HashMap<&str, &Layer>, id: &str) -> bool {
    let Some(layer) = by_id.get(id).copied() else {
        return false;
    };
    if layer.layer_type == LayerType::Audio || is_component_background(layer) {
        return false;
    }
    if !layer.visible || layer.locked {
        return false;
    }
    ancestors_of(layer, by_id)
        .iter()
        .all(|a| a.visible && !a.locked)
}

/// Group-first canvas picking (`engine/selection.js pickLayer`).
pub fn pick_layer(
    layers: &[Layer],
    candidate_ids: &[String],
    selected_ids: &[String],
    deep: bool,
) -> Option<String> {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let leaf = candidate_ids
        .iter()
        .find(|id| selectable_on_canvas(&by_id, id))?;
    if deep {
        return Some(leaf.clone());
    }
    let mut chain: Vec<String> = vec![leaf.clone()];
    for anc in ancestors_of(by_id[leaf.as_str()], &by_id) {
        chain.push(anc.id.clone());
    }
    chain.reverse();

    let mut context: HashSet<&str> = HashSet::new();
    for sid in selected_ids {
        if let Some(l) = by_id.get(sid.as_str()).copied() {
            for anc in ancestors_of(l, &by_id) {
                context.insert(anc.id.as_str());
            }
        }
    }
    for index in (1..chain.len()).rev() {
        let pid = by_id
            .get(chain[index].as_str())
            .and_then(|l| l.parent_id.as_deref());
        if pid.is_some_and(|p| context.contains(p)) {
            return Some(chain[index].clone());
        }
    }
    chain.into_iter().next()
}

/// Four corners of `layer` in scene pixels in outline order (`engine/selection.js layerQuad`).
pub fn layer_quad(layer: &Layer, layers: &[Layer], scenes: &[Scene]) -> [Point; 4] {
    let geom = geometry_of(layer, scenes, None);
    let mat = world_matrix_of(&geom, layers);
    [
        mat.transform_point(0.0, 0.0),
        mat.transform_point(geom.width, 0.0),
        mat.transform_point(geom.width, geom.height),
        mat.transform_point(0.0, geom.height),
    ]
}

/// Deduplicated `ids` sorted topmost (drawn last) first (`engine/selection.js topmostFirst`).
pub fn topmost_first(layers: &[Layer], ids: &[String]) -> Vec<String> {
    let order = paint_order(layers);
    let mut seen = HashSet::new();
    let mut out: Vec<String> = ids
        .iter()
        .filter(|id| order.contains_key(*id) && seen.insert((*id).clone()))
        .cloned()
        .collect();
    out.sort_by(|a, b| order[b].cmp(&order[a]));
    out
}

// ---------------------------------------------------------------------------
// Multi-transform (`engine/multiTransform.js`)
// ---------------------------------------------------------------------------

/// Unlocked visual root layers selected for transformation.
pub fn transform_targets<'a>(layers: &'a [Layer], selected_ids: &[String]) -> Vec<&'a Layer> {
    alignment_targets(layers, selected_ids)
        .into_iter()
        .filter(|l| !is_effectively_locked(layers, &l.id))
        .collect()
}

/// Nudge selected roots by world delta `(dx, dy)` (`engine/multiTransform.js nudgeSelection`).
pub fn nudge_selection(
    layers: &[Layer],
    selected_ids: &[String],
    dx: f64,
    dy: f64,
) -> Result<Vec<(String, f64, f64)>, OpsError> {
    let mut out = Vec::new();
    for layer in transform_targets(layers, selected_ids) {
        let Some(inv) = parent_matrix_of(layer, layers).inverse() else {
            continue;
        };
        let m = inv.0;
        let x = round6(layer.x + m[0] * dx + m[2] * dy);
        let y = round6(layer.y + m[1] * dx + m[3] * dy);
        if !x.is_finite() || !y.is_finite() || x.abs() > MAX_COORDINATE || y.abs() > MAX_COORDINATE
        {
            return Err(OpsError::Operation(
                "Moving the selection would exceed the supported position range.".to_string(),
            ));
        }
        out.push((layer.id.clone(), x, y));
    }
    Ok(out)
}

/// World-space bounding box around `targets` (`engine/multiTransform.js selectionBox`).
pub fn selection_box(
    targets: &[&Layer],
    layers: &[Layer],
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
) -> Option<BoundingBox> {
    if targets.is_empty() {
        return None;
    }
    let mut corners = Vec::with_capacity(targets.len() * 4);
    for layer in targets {
        parent_matrix_of(layer, layers).inverse()?;
        let geom = geometry_of(layer, scenes, fonts);
        let mat = world_matrix_of(&geom, layers);
        for (x, y) in [
            (0.0, 0.0),
            (geom.width, 0.0),
            (geom.width, geom.height),
            (0.0, geom.height),
        ] {
            let pt = mat.transform_point(x, y);
            if !pt.x.is_finite() || !pt.y.is_finite() {
                return None;
            }
            corners.push(pt);
        }
    }
    Some(sized_box(box_around(&corners)?))
}

/// Scale matrix mapping bounding box `from` to `to` (`engine/multiTransform.js boxScaleMatrix`).
pub fn box_scale_matrix(from: BoundingBox, to: BoundingBox) -> Result<Affine2D, OpsError> {
    if !(from.width > 0.0 && from.height > 0.0 && to.width > 0.0 && to.height > 0.0) {
        return Err(OpsError::Operation(
            "Scaling needs a positive selection size.".to_string(),
        ));
    }
    let across = to.width / from.width;
    let down = to.height / from.height;
    Ok(Affine2D::new(
        across,
        0.0,
        0.0,
        down,
        to.x - across * from.x,
        to.y - down * from.y,
    ))
}

/// Rotation matrix around `center` by `degrees` (`engine/multiTransform.js rotationAbout`).
pub fn rotation_about(center: Point, degrees: f64) -> Affine2D {
    let rad = degrees.to_radians();
    let (s, c) = rad.sin_cos();
    Affine2D::new(
        c,
        s,
        -s,
        c,
        center.x - c * center.x + s * center.y,
        center.y - s * center.x - c * center.y,
    )
}

/// Conjugate world transform `t` into `layer`'s parent space (`engine/multiTransform.js inParentSpace`).
pub fn in_parent_space(layer: &Layer, layers: &[Layer], t: Affine2D) -> Option<Affine2D> {
    let p = parent_matrix_of(layer, layers);
    let to_parent = p.inverse()?;
    Some(to_parent.multiply(t).multiply(p))
}

/// Scale selected roots by world transform `t` (`engine/multiTransform.js scaleSelection`).
pub fn scale_selection(
    start: &[Layer],
    target_ids: &[String],
    t: Affine2D,
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
) -> Result<Vec<Layer>, OpsError> {
    if t == Affine2D::IDENTITY {
        return Ok(Vec::new());
    }
    let mut changes = Vec::new();
    for layer in transform_targets(start, target_ids) {
        let m = in_parent_space(layer, start, t).ok_or_else(|| {
            OpsError::Operation("A group around the selection is scaled to zero.".to_string())
        })?;
        let source = with_drawn_box(layer, fonts).ok_or_else(|| {
            OpsError::Operation(
                "Auto-sized text animates its width or height. Set its sizing to Fixed before resizing the selection."
                    .to_string(),
            )
        })?;
        let mut geom = source.clone();
        geom.animations = Vec::new();
        if geom.layer_type == LayerType::Text {
            geom.text_resize = TextResize::Fixed;
        }
        let temp_layers: Vec<Layer> = start
            .iter()
            .map(|item| {
                if item.id == layer.id {
                    geom.clone()
                } else {
                    item.clone()
                }
            })
            .collect();
        let mut layer_changes = stretch_layer_by(&temp_layers, &layer.id, m, scenes, fonts)?;
        if let Some(first) = layer_changes.first_mut() {
            first.animations = source.animations;
            if layer.layer_type == LayerType::Text && layer.text_resize != TextResize::Fixed {
                first.text_resize = TextResize::Fixed;
            }
        }
        changes.extend(layer_changes);
    }
    Ok(changes)
}

/// Rotate selected roots by world transform `t` (`engine/multiTransform.js rotateSelection`).
pub fn rotate_selection(
    start: &[Layer],
    target_ids: &[String],
    t: Affine2D,
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
) -> Result<Vec<Layer>, OpsError> {
    if t == Affine2D::IDENTITY {
        return Ok(Vec::new());
    }
    let mut changes = Vec::new();
    for layer in transform_targets(start, target_ids) {
        let m = in_parent_space(layer, start, t).ok_or_else(|| {
            OpsError::Operation("A group around the selection is scaled to zero.".to_string())
        })?;
        let source = with_drawn_box(layer, fonts).unwrap_or_else(|| layer.clone());
        let mut probe = source.clone();
        probe.animations = Vec::new();
        let size = geometry_of(&probe, scenes, fonts);
        let pose = reparent_layer(&probe, m, &size)?;
        let mut out = source;
        out.x = pose.x;
        out.y = pose.y;
        out.rotation = pose.rotation;
        out.scale_x = pose.scale_x;
        out.scale_y = pose.scale_y;
        out.skew_x = pose.skew_x;
        changes.push(out);
    }
    Ok(changes)
}

// ---------------------------------------------------------------------------
// Multi-layer editing (`engine/multiEdit.js`)
// ---------------------------------------------------------------------------

const PROTECTED_KEYS: &[&str] = &["id", "type", "parentId", "componentSceneId", "src"];

/// True when a multi-layer property edit of `key` applies to `layer` (`engine/multiEdit.js`).
pub fn can_edit_property(layer: &Layer, key: &str) -> bool {
    if PROTECTED_KEYS.contains(&key) {
        return false;
    }
    let lt = layer.layer_type;
    match key {
        "x" | "y" | "rotation" | "scaleX" | "scaleY" | "skewX" | "opacity" | "blur" | "shadow"
        | "blendMode" | "isMask" | "maskInvert" | "maskMode" => lt != LayerType::Audio,
        "width" | "height" | "lockAspect" => lt != LayerType::Audio && lt != LayerType::Component,
        "fill" | "fillEnabled" => matches!(
            lt,
            LayerType::Rectangle
                | LayerType::Ellipse
                | LayerType::Star
                | LayerType::Path
                | LayerType::Text
                | LayerType::Group
        ),
        "stroke" | "strokeWidth" => matches!(
            lt,
            LayerType::Rectangle
                | LayerType::Ellipse
                | LayerType::Star
                | LayerType::Path
                | LayerType::Text
                | LayerType::Group
                | LayerType::Image
                | LayerType::Video
        ),
        "strokeAlign" => matches!(
            lt,
            LayerType::Rectangle
                | LayerType::Ellipse
                | LayerType::Star
                | LayerType::Path
                | LayerType::Group
                | LayerType::Image
                | LayerType::Video
        ),
        "radius" | "cornerRadii" => matches!(
            lt,
            LayerType::Rectangle | LayerType::Group | LayerType::Image | LayerType::Video
        ),
        "donut" | "sweep" | "startAngle" => lt == LayerType::Ellipse,
        "spikes" | "starThickness" => lt == LayerType::Star,
        "path" => lt == LayerType::Path,
        "clipContent" => matches!(lt, LayerType::Component | LayerType::Group),
        "isMaskGroup" => lt == LayerType::Group,
        "componentStart" | "componentVisibility" => lt == LayerType::Component,
        "mediaStart" | "mediaDuration" | "mediaOffset" | "mediaFreeze" => has_media_play(layer),
        "volume" | "lowpass" | "highpass" | "voiceCleanup" => {
            matches!(lt, LayerType::Video | LayerType::Audio)
        }
        "morphIn" | "log" | "mediaInterpolation" | "mediaMotionBlur" => lt == LayerType::Video,
        "mediaSpeed" | "mediaReverse" | "mediaFrameRate" => {
            matches!(lt, LayerType::Video | LayerType::Audio | LayerType::Image)
        }
        "mediaPitch" => matches!(lt, LayerType::Video | LayerType::Audio),
        "text" | "textStyleRanges" | "fontFamily" | "fontSource" | "fontSize" | "fontWeight"
        | "fontStyle" | "lineHeight" | "letterSpacing" | "textAlign" | "verticalAlign"
        | "textResize" | "textCase" | "kerning" | "ligatures" => lt == LayerType::Text,
        _ => true,
    }
}

/// Shared vs Mixed state for multi-layer inspector fields (`engine/multiEdit.js sharedValue`).
#[derive(Debug, Clone, PartialEq)]
pub enum SharedState<T> {
    Empty,
    Shared(T),
    Mixed,
}

/// Compute shared or `Mixed` state across `layers` for a property extractor.
pub fn shared_value<F>(layers: &[&Layer], read: F) -> SharedState<Value>
where
    F: Fn(&Layer) -> Option<Value>,
{
    if layers.is_empty() {
        return SharedState::Empty;
    }
    let normalize = |v: Value| -> Value {
        if let Some(n) = v.as_f64() {
            Value::from((n * 10000.0).round() / 10000.0)
        } else {
            v
        }
    };
    let mut first_raw: Option<Value> = None;
    let mut first_shown: Option<Value> = None;
    for layer in layers {
        let styled = effective_box_style(layer);
        let Some(val) = read(&styled) else {
            return SharedState::Mixed;
        };
        let shown = normalize(val.clone());
        match &first_shown {
            None => {
                first_raw = Some(val);
                first_shown = Some(shown);
            }
            Some(prev) => {
                if !same_json_value(prev, &shown) {
                    return SharedState::Mixed;
                }
            }
        }
    }
    match first_raw {
        Some(v) => SharedState::Shared(v),
        None => SharedState::Empty,
    }
}

/// Filter `patch` to only properties editable on `layer`.
pub fn editable_patch(layer: &Layer, patch: &Map<String, Value>) -> Option<Map<String, Value>> {
    let filtered: Map<String, Value> = patch
        .iter()
        .filter(|(k, _)| can_edit_property(layer, k))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    if filtered.is_empty() {
        None
    } else {
        Some(filtered)
    }
}

const PLAY_SETTINGS: &[&str] = &[
    "mediaOffset",
    "mediaDuration",
    "mediaStart",
    "mediaFreeze",
    "volume",
];
const PLAY_NUMBERS: &[&str] = &["mediaOffset", "mediaDuration", "mediaStart", "volume"];

/// Validate and apply an `update_layers` multi-edit across `layer_ids` (`engine/multiEdit.js`).
pub fn edit_layers(
    layers: &[Layer],
    layer_ids: &[String],
    properties: &Map<String, Value>,
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
) -> Result<Vec<Layer>, OpsError> {
    if properties.is_empty() {
        return Err(OpsError::Operation(
            "update_layers needs properties: an object of layer properties, such as { \"opacity\": 0.5 }."
                .to_string(),
        ));
    }
    let refused: Vec<&str> = properties
        .keys()
        .filter(|k| PROTECTED_KEYS.contains(&k.as_str()) || k.as_str() == "animations")
        .map(String::as_str)
        .collect();
    if !refused.is_empty() {
        return Err(OpsError::Operation(format!(
            "update_layers can't change {}. Use move_layers to change a layer's group, and the animation operations for animations.",
            refused.join(", ")
        )));
    }
    let selected_layers: Vec<&Layer> = layer_ids
        .iter()
        .map(|id| {
            layers
                .iter()
                .find(|l| &l.id == id)
                .ok_or_else(|| OpsError::Operation(format!("Layer {id} was not found.")))
        })
        .collect::<Result<Vec<_>, OpsError>>()?;

    for (key, val) in properties {
        if !selected_layers.iter().any(|l| can_edit_property(l, key)) {
            return Err(OpsError::Operation(format!(
                "None of the listed layers has {key}."
            )));
        }
        if PLAY_NUMBERS.contains(&key.as_str()) && !val.as_f64().is_some_and(f64::is_finite) {
            return Err(OpsError::Operation(format!(
                "update_layers {key} must be a number."
            )));
        }
    }

    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let selected_set: HashSet<&str> = layer_ids.iter().map(String::as_str).collect();
    let mut order: Vec<(String, usize)> = layers
        .iter()
        .filter(|l| selected_set.contains(l.id.as_str()))
        .map(|l| (l.id.clone(), ancestors_of(l, &by_id).len()))
        .collect();
    order.sort_by_key(|(_, d)| *d);

    let mut next = layers.to_vec();
    for (id, _) in order {
        let idx = next.iter().position(|l| l.id == id).unwrap();
        let layer = next[idx].clone();
        let Some(own) = editable_patch(&layer, properties) else {
            continue;
        };
        let mut patched_map = script_patch(&layer, &own)?;
        for &key in PLAY_SETTINGS {
            if !patched_map.contains_key(key) {
                continue;
            }
            if key == "mediaDuration" && properties.get(key).and_then(Value::as_f64) == Some(0.0) {
                continue;
            }
            let temp_layer = apply_json_patch_to_layer(&layer, &patched_map)?;
            let play_patch = play_field_patch(&temp_layer, key, &properties[key])?;
            for (pk, pv) in play_patch {
                patched_map.insert(pk, pv);
            }
        }
        let btree: BTreeMap<String, Value> = patched_map
            .iter()
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let box_patched = box_style_patch(&layer, &btree);
        let patch_map: Map<String, Value> = box_patched.into_iter().collect();

        if layer.layer_type == LayerType::Group
            && (patch_map.contains_key("width") || patch_map.contains_key("height"))
        {
            let bx = patch_map
                .get("x")
                .and_then(Value::as_f64)
                .unwrap_or(layer.x);
            let by = patch_map
                .get("y")
                .and_then(Value::as_f64)
                .unwrap_or(layer.y);
            let bw = patch_map
                .get("width")
                .and_then(Value::as_f64)
                .unwrap_or(layer.width);
            let bh = patch_map
                .get("height")
                .and_then(Value::as_f64)
                .unwrap_or(layer.height);
            let resized = resize_group(&next, &layer.id, (bx, by, bw, bh), true, scenes, fonts)?;
            let mut updated_group = apply_json_patch_to_layer(&layer, &patch_map)?;
            if let Some(first) = resized.first() {
                updated_group.x = first.x;
                updated_group.y = first.y;
                updated_group.width = first.width;
                updated_group.height = first.height;
            }
            let mut change_map: HashMap<String, Layer> =
                resized.into_iter().map(|c| (c.id.clone(), c)).collect();
            change_map.insert(updated_group.id.clone(), updated_group);
            for item in &mut next {
                if let Some(ch) = change_map.remove(&item.id) {
                    *item = ch;
                }
            }
            continue;
        }

        if layer.layer_type == LayerType::Text {
            let mut proposed = patch_text_layer(&layer, &patch_map)?;
            if !patch_map.contains_key("textResize") {
                if patch_map.contains_key("height") {
                    proposed.text_resize = TextResize::Fixed;
                } else if patch_map.contains_key("width")
                    && layer.text_resize == TextResize::WidthHeight
                {
                    proposed.text_resize = TextResize::Height;
                }
            }
            next[idx] = resize_text_layer_schema(&proposed, fonts);
        } else {
            next[idx] = apply_json_patch_to_layer(&layer, &patch_map)?;
        }
    }

    Ok(next)
}

// ---------------------------------------------------------------------------
// Preset animation carrying (`engine/presetMove.js`)
// ---------------------------------------------------------------------------

/// Shift preset animations on `after` when `x`, `y`, `width`, or `height` changed from `before`
/// (`engine/presetMove.js movePresetAnimations`).
pub fn move_preset_animations(
    before: &Layer,
    after: &Layer,
    document: Option<&Document>,
    fonts: Option<&FontRegistry>,
) -> (Vec<Animation>, Vec<(String, String)>) {
    if before.x == after.x
        && before.y == after.y
        && before.width == after.width
        && before.height == after.height
    {
        return (after.animations.clone(), Vec::new());
    }
    let scenes: &[Scene] = document.map(|d| d.scenes.as_slice()).unwrap_or(&[]);
    let was = geometry_of(before, scenes, fonts);
    let now = geometry_of(after, scenes, fonts);
    let mut moved: Vec<(String, String)> = Vec::new();

    fn carry(
        anim: &Animation,
        was: &Layer,
        now: &Layer,
        moved: &mut Vec<(String, String)>,
    ) -> Animation {
        match anim {
            Animation::Composed(comp) => {
                let mut next = comp.clone();
                next.animations = comp
                    .animations
                    .iter()
                    .map(|c| carry(c, was, now, moved))
                    .collect();
                Animation::Composed(next)
            }
            Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                let Some(ref preset) = t.preset else {
                    return anim.clone();
                };
                let (Ok(old_gen), Ok(new_gen)) =
                    (preset_values(preset, was), preset_values(preset, now))
                else {
                    return anim.clone();
                };
                let shift_side = |cur: &BTreeMap<String, Value>,
                                  old_side: &BTreeMap<String, Value>,
                                  new_side: &BTreeMap<String, Value>|
                 -> (BTreeMap<String, Value>, bool) {
                    let mut out = cur.clone();
                    let mut changed = false;
                    for key in ["x", "y"] {
                        let old_v = old_side.get(key).and_then(Value::as_f64).unwrap_or(0.0);
                        let new_v = new_side.get(key).and_then(Value::as_f64).unwrap_or(0.0);
                        let delta = new_v - old_v;
                        if delta.abs() < 1e-9 {
                            continue;
                        }
                        if let Some(v) = cur.get(key).and_then(Value::as_f64) {
                            out.insert(key.to_string(), Value::from(round6(v + delta)));
                            changed = true;
                        }
                    }
                    (out, changed)
                };
                let (new_from, cf) = shift_side(&t.from, &old_gen.from, &new_gen.from);
                let (new_to, ct) = shift_side(&t.to, &old_gen.to, &new_gen.to);
                if !cf && !ct {
                    return anim.clone();
                }
                moved.push((t.id.clone(), t.name.clone()));
                let mut next = t.clone();
                next.from = new_from;
                next.to = new_to;
                match anim {
                    Animation::In(_) => Animation::In(next),
                    Animation::Out(_) => Animation::Out(next),
                    Animation::Custom(_) => Animation::Custom(next),
                    _ => unreachable!(),
                }
            }
            other => other.clone(),
        }
    }

    let carried: Vec<Animation> = after
        .animations
        .iter()
        .map(|a| carry(a, &was, &now, &mut moved))
        .collect();
    (carried, moved)
}

// ---------------------------------------------------------------------------
// 7. Resize math (`engine/transformMath.js`), drag (`selectionTransformDrag.js`),
//    and numeric field transforms (`selectionTransformFields.js`)
// ---------------------------------------------------------------------------

pub const MAX_RESIZE_SIZE: f64 = 65_536.0;
const MIN_DRAG_SIZE: f64 = 1.0;
const MIN_FIELD_SIZE: f64 = 0.001;

/// Normalized fixed point `{ u, v }` on a box (`0` left/top, `0.5` center, `1` right/bottom).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FixedPoint {
    pub u: f64,
    pub v: f64,
}

/// Options for `resize_box`.
#[derive(Debug, Clone, Copy)]
pub struct ResizeBoxOptions {
    pub dx: f64,
    pub dy: f64,
    pub h: i8,
    pub v: i8,
    pub keep_aspect: bool,
    pub from_center: bool,
    pub min: f64,
    pub max: f64,
}

impl Default for ResizeBoxOptions {
    fn default() -> Self {
        Self {
            dx: 0.0,
            dy: 0.0,
            h: 1,
            v: 1,
            keep_aspect: false,
            from_center: false,
            min: MIN_DRAG_SIZE,
            max: MAX_RESIZE_SIZE,
        }
    }
}

fn require_handle(h: i8, v: i8) -> Result<(), OpsError> {
    let valid = |s: i8| s == -1 || s == 0 || s == 1;
    if !valid(h) || !valid(v) || (h == 0 && v == 0) {
        return Err(OpsError::Operation(
            "A handle is a corner or an edge: h and v are -1, 0 or 1, not both 0.".to_string(),
        ));
    }
    Ok(())
}

/// Fixed point of a box that stays put while handle `(h, v)` is dragged (`transformMath.js`).
pub fn fixed_point(
    h: i8,
    v: i8,
    from_center: bool,
    keep_aspect: bool,
) -> Result<FixedPoint, OpsError> {
    require_handle(h, v)?;
    let fraction = |sign: i8| -> f64 {
        if from_center {
            0.5
        } else if sign > 0 {
            0.0
        } else if sign < 0 {
            1.0
        } else if keep_aspect {
            0.5
        } else {
            0.0
        }
    };
    Ok(FixedPoint {
        u: fraction(h),
        v: fraction(v),
    })
}

/// New `(width, height)` after dragging handle `(h, v)` by `(dx, dy)` (`transformMath.js resizeBox`).
pub fn resize_box(
    start_width: f64,
    start_height: f64,
    opts: ResizeBoxOptions,
) -> Result<(f64, f64), OpsError> {
    if !start_width.is_finite()
        || start_width <= 0.0
        || !start_height.is_finite()
        || start_height <= 0.0
    {
        return Err(OpsError::Operation(
            "A layer needs a positive width and height to resize.".to_string(),
        ));
    }
    require_handle(opts.h, opts.v)?;
    if !opts.dx.is_finite() || !opts.dy.is_finite() {
        return Err(OpsError::Operation(
            "The resize distance must be finite.".to_string(),
        ));
    }
    let stretch = if opts.from_center { 2.0 } else { 1.0 };
    let width = if opts.h != 0 {
        start_width + stretch * (opts.h as f64) * opts.dx
    } else {
        start_width
    };
    let height = if opts.v != 0 {
        start_height + stretch * (opts.v as f64) * opts.dy
    } else {
        start_height
    };
    let min_w = opts.min.min(start_width);
    let min_h = opts.min.min(start_height);
    if !opts.keep_aspect {
        return Ok((width.clamp(min_w, opts.max), height.clamp(min_h, opts.max)));
    }
    let across = width / start_width;
    let down = height / start_height;
    let mut ratio = if opts.v == 0 {
        across
    } else if opts.h == 0 {
        down
    } else if (across - 1.0).abs() >= (down - 1.0).abs() {
        across
    } else {
        down
    };
    let lowest = (min_w / start_width).max(min_h / start_height);
    let highest = lowest.max((opts.max / start_width).min(opts.max / start_height));
    ratio = ratio.clamp(lowest, highest);
    Ok((start_width * ratio, start_height * ratio))
}

/// Compute `(x, y)` that keeps `fixed` of `start` at the same world point (`transformMath.js placeResized`).
pub fn place_resized(start: &Layer, next: &Layer, fixed: FixedPoint) -> (f64, f64) {
    let before =
        layer_matrix_of(start).transform_point(fixed.u * start.width, fixed.v * start.height);
    let mut zero = next.clone();
    zero.x = 0.0;
    zero.y = 0.0;
    let offset =
        layer_matrix_of(&zero).transform_point(fixed.u * next.width, fixed.v * next.height);
    (before.x - offset.x, before.y - offset.y)
}

/// Compute Inspector patch when typing `value` into `"width"` or `"height"` (`transformMath.js sizeFieldPatch`).
pub fn size_field_patch(
    layer: &Layer,
    key: &str,
    value: f64,
    min: Option<f64>,
    max: Option<f64>,
) -> Result<BTreeMap<String, f64>, OpsError> {
    if key != "width" && key != "height" {
        return Err(OpsError::Operation(
            "sizeFieldPatch changes width or height.".to_string(),
        ));
    }
    let min_v = min.unwrap_or(MIN_FIELD_SIZE);
    let max_v = max.unwrap_or(MAX_RESIZE_SIZE);
    let mut patch = BTreeMap::new();
    if !layer.lock_aspect
        || !layer.width.is_finite()
        || layer.width <= 0.0
        || !layer.height.is_finite()
        || layer.height <= 0.0
        || !value.is_finite()
    {
        patch.insert(key.to_string(), value);
        return Ok(patch);
    }
    let (other, ratio) = if key == "width" {
        ("height", layer.height / layer.width)
    } else {
        ("width", layer.width / layer.height)
    };
    let mut edited = value.clamp(min_v, max_v);
    let mut derived = edited * ratio;
    if derived < min_v {
        derived = min_v;
        edited = (min_v / ratio).clamp(min_v, max_v);
    } else if derived > max_v {
        derived = max_v;
        edited = (max_v / ratio).clamp(min_v, max_v);
    }
    patch.insert(key.to_string(), edited);
    patch.insert(other.to_string(), round6(derived));
    Ok(patch)
}

/// Supported numeric resize anchors (`selectionTransformFields.js SELECTION_RESIZE_ANCHORS`).
pub const SELECTION_RESIZE_ANCHORS: &[(&str, &str, f64, f64)] = &[
    ("center", "Center", 0.5, 0.5),
    ("top-left", "Top left", 0.0, 0.0),
    ("top", "Top center", 0.5, 0.0),
    ("top-right", "Top right", 1.0, 0.0),
    ("left", "Left center", 0.0, 0.5),
    ("right", "Right center", 1.0, 0.5),
    ("bottom-left", "Bottom left", 0.0, 1.0),
    ("bottom", "Bottom center", 0.5, 1.0),
    ("bottom-right", "Bottom right", 1.0, 1.0),
];

/// Options for `selection_resize_at`.
#[derive(Debug, Clone, Copy, Default)]
pub struct SelectionResizeOptions {
    pub keep_aspect: bool,
    pub from_center: bool,
    pub pivot: Option<FixedPoint>,
    pub own_values_only: bool,
}

/// Result of `selection_resize_at`.
#[derive(Debug, Clone)]
pub struct SelectionResizeResult {
    pub width: f64,
    pub height: f64,
    pub transform: Affine2D,
    pub changes: Vec<Layer>,
    pub reason: Option<String>,
}

/// Calculate a whole selection resize drag, falling back to proportional scaling on uneven stretch
/// (`selectionTransformDrag.js selectionResizeAt`).
#[allow(clippy::too_many_arguments)]
pub fn selection_resize_at(
    start: &[Layer],
    ids: &[String],
    sel_box: &BoundingBox,
    dx: f64,
    dy: f64,
    h: i8,
    v: i8,
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
    options: SelectionResizeOptions,
) -> Result<SelectionResizeResult, OpsError> {
    let calculate = |keep_aspect: bool| -> Result<SelectionResizeResult, OpsError> {
        let (w, h_out) = resize_box(
            sel_box.width,
            sel_box.height,
            ResizeBoxOptions {
                dx,
                dy,
                h,
                v,
                keep_aspect,
                from_center: options.from_center,
                min: MIN_DRAG_SIZE,
                max: f64::INFINITY,
            },
        )?;
        let fp = match options.pivot {
            Some(p) => p,
            None => fixed_point(h, v, options.from_center, keep_aspect)?,
        };
        let mut start_box = create_layer_with_id(LayerType::Rectangle, "_sel_box");
        start_box.x = sel_box.x;
        start_box.y = sel_box.y;
        start_box.width = sel_box.width;
        start_box.height = sel_box.height;
        let mut next_box = start_box.clone();
        next_box.width = w;
        next_box.height = h_out;
        let (nx, ny) = place_resized(&start_box, &next_box, fp);
        let destination = BoundingBox {
            x: nx,
            y: ny,
            width: w,
            height: h_out,
        };
        let transform = box_scale_matrix(*sel_box, destination)?;
        let changes = scale_selection(start, ids, transform, scenes, fonts)?;
        Ok(SelectionResizeResult {
            width: w,
            height: h_out,
            transform,
            changes,
            reason: None,
        })
    };

    match calculate(options.keep_aspect) {
        Ok(res) => Ok(res),
        Err(OpsError::UnevenStretch { reason, .. }) if !options.keep_aspect => {
            let mut res = calculate(true)?;
            res.reason = Some(reason);
            Ok(res)
        }
        Err(err) => Err(err),
    }
}

/// Which transform handles are available for numeric field transforms.
#[derive(Debug, Clone, Copy)]
pub struct SelectionTransformHandles {
    pub resize: bool,
    pub rotate: bool,
}

impl Default for SelectionTransformHandles {
    fn default() -> Self {
        Self {
            resize: true,
            rotate: true,
        }
    }
}

/// Action passed to `selection_transform_from_fields`.
#[derive(Debug, Clone)]
pub enum SelectionTransformAction {
    Scale {
        scale_x: f64,
        scale_y: f64,
        keep_aspect: bool,
        anchor: String,
    },
    Rotate {
        degrees: f64,
    },
}

/// Output of `selection_transform_from_fields`.
#[derive(Debug, Clone)]
pub struct SelectionTransformResult {
    pub transform: Affine2D,
    pub changes: Vec<Layer>,
    pub message: String,
    pub reason: Option<String>,
}

/// Apply numeric scale or rotation fields to a multi-selection (`selectionTransformFields.js`).
#[allow(clippy::too_many_arguments)]
pub fn selection_transform_from_fields(
    layers: &[Layer],
    ids: &[String],
    sel_box: Option<&BoundingBox>,
    action: &SelectionTransformAction,
    handles: SelectionTransformHandles,
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
    own_values_only: bool,
) -> Result<SelectionTransformResult, OpsError> {
    let targets = transform_targets(layers, ids);
    let Some(b) = sel_box else {
        return Err(OpsError::Operation(
            "Select layers with a usable transform box.".to_string(),
        ));
    };
    if targets.is_empty() {
        return Err(OpsError::Operation(
            "Select layers with a usable transform box.".to_string(),
        ));
    }
    match action {
        SelectionTransformAction::Scale {
            scale_x,
            scale_y,
            keep_aspect: ask_aspect,
            anchor: anchor_id,
        } => {
            if !handles.resize {
                return Err(OpsError::Operation(
                    "The selection cannot be resized at this playhead or with the current tool."
                        .to_string(),
                ));
            }
            if !scale_x.is_finite() {
                return Err(OpsError::Operation(
                    "Width scale needs a finite number.".to_string(),
                ));
            }
            if !scale_y.is_finite() {
                return Err(OpsError::Operation(
                    "Height scale needs a finite number.".to_string(),
                ));
            }
            if *scale_x <= 0.0 || *scale_y <= 0.0 {
                return Err(OpsError::Operation(
                    "Selection scale must be greater than zero.".to_string(),
                ));
            }
            let keep_aspect = *ask_aspect || targets.iter().any(|l| l.lock_aspect);
            if keep_aspect && (scale_x - scale_y).abs() > 1e-12 {
                return Err(OpsError::Operation(
                    "Use equal width and height scales while proportions are locked.".to_string(),
                ));
            }
            let anchor_key = if anchor_id.is_empty() {
                "center"
            } else {
                anchor_id.as_str()
            };
            let Some(&(_, label, u, v)) = SELECTION_RESIZE_ANCHORS
                .iter()
                .find(|&&(id, _, _, _)| id == anchor_key)
            else {
                return Err(OpsError::Operation(
                    "Choose a supported resize anchor.".to_string(),
                ));
            };
            let dx = b.width * (scale_x / 100.0 - 1.0) / 2.0;
            let dy = b.height * (scale_y / 100.0 - 1.0) / 2.0;
            let res = selection_resize_at(
                layers,
                ids,
                b,
                dx,
                dy,
                1,
                1,
                scenes,
                fonts,
                SelectionResizeOptions {
                    keep_aspect,
                    from_center: true,
                    pivot: Some(FixedPoint { u, v }),
                    own_values_only,
                },
            )?;
            let pct = |s: f64| (s * 100_000.0).round() / 1000.0;
            let suffix = match &res.reason {
                Some(r) => format!(" {r}, so the selection keeps its proportions."),
                None => String::new(),
            };
            let message = format!(
                "Scaled the selection to {}% width and {}% height about {}.{}",
                pct(res.transform.0[0]),
                pct(res.transform.0[3]),
                label.to_lowercase(),
                suffix
            );
            Ok(SelectionTransformResult {
                transform: res.transform,
                changes: res.changes,
                message,
                reason: res.reason,
            })
        }
        SelectionTransformAction::Rotate { degrees } => {
            if !handles.rotate {
                return Err(OpsError::Operation(
                    "The selection cannot be rotated at this playhead or with the current tool."
                        .to_string(),
                ));
            }
            if !degrees.is_finite() {
                return Err(OpsError::Operation(
                    "Rotation needs a finite number.".to_string(),
                ));
            }
            let center = Point::new(b.x + b.width / 2.0, b.y + b.height / 2.0);
            let transform = rotation_about(center, *degrees);
            let changes = rotate_selection(layers, ids, transform, scenes, fonts)?;
            Ok(SelectionTransformResult {
                transform,
                changes,
                message: format!(
                    "Rotated the selection {degrees} degrees about its shared center."
                ),
                reason: None,
            })
        }
    }
}
