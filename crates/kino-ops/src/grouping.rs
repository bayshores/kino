//! Layer tree hierarchy, coordinate-preserving grouping/ungrouping, reparenting with animation
//! key re-baking, group resizing, and stacking order / flag operations.
//!
//! Ports `engine/layerTree.js`, `engine/grouping.js`, `engine/reparent.js`,
//! `engine/groupResize.js`, `engine/layerOrder.js`, and `engine/boxHitTest.js`.

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_anim::{
    ExpandComponentsOptions, component_meta_str, effective_box_style, expand_components,
    flatten_animations,
};
use kino_geom::{
    Affine2D, LayerTransform, Point, layer_matrix, pivot_of, resolved_corner_radii,
    transform_properties,
};
use kino_schema::{
    Animation, Document, Layer, LayerType, MAX_COORDINATE, MAX_DIMENSION, MAX_PLAYBACK_WINDOWS,
    MotionPath, Paint, PathBounds, PlaybackWindow, Scene, StrokeAlign, TextResize,
    create_layer_with_id,
};
use kino_text::FontRegistry;
use serde_json::Value;
use uuid::Uuid;

use crate::OpsError;
use crate::helpers::resize_text_layer_schema;
use crate::transform::{geometry_of, shift_animation};

const MAX_ROTATION: f64 = 360_000.0;
const MAX_SCALE: f64 = 1_000.0;
const MAX_SKEW: f64 = 89.999;
const MIN_DIMENSION: f64 = 0.001;
const SNAP: f64 = 1e-10;
const TOLERANCE: f64 = 1e-9;
const EVEN: f64 = 1e-8;

/// Named stacking-order moves supported by `reorder_layers`.
pub const ORDER_MOVES: &[&str] = &["front", "back", "forward", "backward"];

fn label(layer: &Layer) -> String {
    let name = if layer.name.is_empty() {
        &layer.id
    } else {
        &layer.name
    };
    format!("\u{201C}{name}\u{201D}")
}

fn label_id(id: &str) -> String {
    format!("\u{201C}{id}\u{201D}")
}

fn tidy(value: f64) -> f64 {
    let v = (value * 1e12).round() / 1e12;
    if v == 0.0 { 0.0 } else { v }
}

fn round6(value: f64) -> f64 {
    let v = (value * 1e6).round() / 1e6;
    if v == 0.0 { 0.0 } else { v }
}

fn snap_edge(value: f64) -> f64 {
    let rounded = round6(value);
    if (rounded - rounded.round()).abs() < 1e-6 {
        rounded.round()
    } else {
        rounded
    }
}

fn snap_entry(value: f64) -> f64 {
    for target in [0.0, 1.0, -1.0] {
        if (value - target).abs() < SNAP {
            return target;
        }
    }
    value
}

// ---------------------------------------------------------------------------
// Layer transform & matrix helpers
// ---------------------------------------------------------------------------

/// Build a `LayerTransform` from a `Layer`.
pub fn layer_transform(layer: &Layer) -> LayerTransform {
    LayerTransform {
        x: layer.x,
        y: layer.y,
        width: layer.width,
        height: layer.height,
        rotation: layer.rotation,
        scale_x: layer.scale_x,
        scale_y: layer.scale_y,
        skew_x: layer.skew_x,
        skew_y: layer.skew_y.unwrap_or(0.0),
        anchor: layer.anchor,
    }
}

/// Local affine matrix for `layer`.
pub fn layer_matrix_of(layer: &Layer) -> Affine2D {
    layer_matrix(&layer_transform(layer))
}

/// Composed matrix of all parent groups of `layer` in `layers`.
pub fn parent_matrix_of(layer: &Layer, layers: &[Layer]) -> Affine2D {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let mut ancestors = Vec::new();
    let mut visited = HashSet::new();
    visited.insert(layer.id.as_str());
    let mut current = layer.parent_id.as_deref();
    while let Some(pid) = current {
        if !visited.insert(pid) {
            break;
        }
        let Some(parent) = by_id.get(pid).copied() else {
            break;
        };
        ancestors.push(parent);
        current = parent.parent_id.as_deref();
    }
    let mut matrix = Affine2D::IDENTITY;
    for ancestor in ancestors.into_iter().rev() {
        matrix = matrix.multiply(layer_matrix_of(ancestor));
    }
    matrix
}

/// World matrix for `layer` in `layers`.
pub fn world_matrix_of(layer: &Layer, layers: &[Layer]) -> Affine2D {
    parent_matrix_of(layer, layers).multiply(layer_matrix_of(layer))
}

// ---------------------------------------------------------------------------
// Layer tree helpers (`engine/layerTree.js`)
// ---------------------------------------------------------------------------

/// Ancestor groups of `layer`, nearest first (stops on missing parent or loop).
pub fn ancestors_of<'a>(layer: &Layer, by_id: &HashMap<&str, &'a Layer>) -> Vec<&'a Layer> {
    let mut ancestors = Vec::new();
    let mut visited = HashSet::new();
    visited.insert(layer.id.as_str());
    let mut parent = layer
        .parent_id
        .as_deref()
        .and_then(|id| by_id.get(id).copied());
    while let Some(p) = parent {
        if !visited.insert(p.id.as_str()) {
            break;
        }
        ancestors.push(p);
        parent = p.parent_id.as_deref().and_then(|id| by_id.get(id).copied());
    }
    ancestors
}

/// True when the layer or any ancestor group is locked (`engine/layerTree.js`).
pub fn is_effectively_locked(layers: &[Layer], id: &str) -> bool {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let Some(layer) = by_id.get(id).copied() else {
        return false;
    };
    if layer.locked {
        return true;
    }
    ancestors_of(layer, &by_id).iter().any(|p| p.locked)
}

/// True when the layer or any ancestor group is hidden (`engine/layerTree.js`).
pub fn is_effectively_hidden(layers: &[Layer], id: &str) -> bool {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let Some(layer) = by_id.get(id).copied() else {
        return false;
    };
    if !layer.visible {
        return true;
    }
    ancestors_of(layer, &by_id).iter().any(|p| !p.visible)
}

/// Filter `ids` keeping only existing layers that are not effectively locked.
pub fn unlocked_layer_ids(layers: &[Layer], ids: &[String]) -> Vec<String> {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    ids.iter()
        .filter(|id| {
            by_id.get(id.as_str()).is_some_and(|layer| {
                !layer.locked && !ancestors_of(layer, &by_id).iter().any(|p| p.locked)
            })
        })
        .cloned()
        .collect()
}

// ---------------------------------------------------------------------------
// Paint order, masks, and group appearance effects (`engine/grouping.js`, `boxHitTest.js`)
// ---------------------------------------------------------------------------

fn children_by_parent(layers: &[Layer]) -> HashMap<Option<&str>, Vec<&Layer>> {
    let by_id: HashSet<&str> = layers.iter().map(|l| l.id.as_str()).collect();
    let mut children: HashMap<Option<&str>, Vec<&Layer>> = HashMap::new();
    children.insert(None, Vec::new());
    for layer in layers {
        let pid = layer.parent_id.as_deref().filter(|id| by_id.contains(id));
        children.entry(pid).or_default().push(layer);
    }
    children
}

/// Each layer's place in drawing order: 0 is drawn first (bottom).
pub fn paint_order(layers: &[Layer]) -> HashMap<String, usize> {
    let children = children_by_parent(layers);
    let mut order: HashMap<String, usize> = HashMap::new();
    fn visit(
        layer: &Layer,
        children: &HashMap<Option<&str>, Vec<&Layer>>,
        order: &mut HashMap<String, usize>,
    ) {
        if order.contains_key(&layer.id) {
            return;
        }
        let idx = order.len();
        order.insert(layer.id.clone(), idx);
        if let Some(kids) = children.get(&Some(layer.id.as_str())) {
            for child in kids {
                visit(child, children, order);
            }
        }
    }
    if let Some(roots) = children.get(&None) {
        for layer in roots {
            visit(layer, &children, &mut order);
        }
    }
    order
}

/// The mask of a mask group: its bottom-most child with `is_mask == true`, or `None`.
pub fn mask_of_group<'a>(group: Option<&Layer>, layers: &'a [Layer]) -> Option<&'a Layer> {
    let g = group?;
    if g.layer_type != LayerType::Group || !g.is_mask_group {
        return None;
    }
    layers
        .iter()
        .find(|l| l.parent_id.as_deref() == Some(g.id.as_str()) && l.is_mask)
}

/// Each mask group's mask: map of `mask_group_id -> Option<mask_layer_id>`.
pub fn group_masks(layers: &[Layer]) -> BTreeMap<String, Option<String>> {
    layers
        .iter()
        .filter(|l| l.layer_type == LayerType::Group && l.is_mask_group)
        .map(|g| {
            (
                g.id.clone(),
                mask_of_group(Some(g), layers).map(|m| m.id.clone()),
            )
        })
        .collect()
}

/// Which layer each standalone mask covers: `mask_id -> Option<target_layer_id>`.
pub fn mask_targets(layers: &[Layer]) -> BTreeMap<String, Option<String>> {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let shown = |layer: &Layer| -> bool {
        layer.visible && ancestors_of(layer, &by_id).iter().all(|a| a.visible)
    };
    let mut targets = BTreeMap::new();
    let children = children_by_parent(layers);
    for (parent_id, all) in children {
        let parent = parent_id.and_then(|id| by_id.get(id).copied());
        let group_mask = parent
            .filter(|p| p.layer_type == LayerType::Group && p.is_mask_group)
            .and_then(|_| all.iter().position(|l| l.is_mask));
        let siblings: &[&Layer] = match group_mask {
            Some(idx) if shown(all[idx]) => &all[idx + 1..],
            _ => &all[..],
        };
        let visible: Vec<&Layer> = siblings.iter().copied().filter(|l| shown(l)).collect();
        let mut index = 0usize;
        while index < visible.len() {
            if !visible[index].is_mask {
                index += 1;
                continue;
            }
            let target = visible.get(index + 1).copied();
            let paired = target.filter(|t| !t.is_mask).map(|t| t.id.clone());
            let has_pair = paired.is_some();
            targets.insert(visible[index].id.clone(), paired);
            if has_pair {
                index += 1;
            }
            index += 1;
        }
    }
    targets
}

/// Layers covered by each mask group's mask: `mask_group_id -> HashSet<layer_id>`.
pub fn mask_group_coverage(layers: &[Layer]) -> HashMap<String, HashSet<String>> {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let mut coverage = HashMap::new();
    for (parent_id, kids) in children_by_parent(layers) {
        let Some(pid) = parent_id else {
            continue;
        };
        let Some(mask) = mask_of_group(by_id.get(pid).copied(), layers) else {
            continue;
        };
        let Some(mask_idx) = kids.iter().position(|l| l.id == mask.id) else {
            continue;
        };
        let above: HashSet<&str> = kids[mask_idx + 1..].iter().map(|l| l.id.as_str()).collect();
        let covered: HashSet<String> = layers
            .iter()
            .filter(|l| {
                above.contains(l.id.as_str())
                    || ancestors_of(l, &by_id)
                        .iter()
                        .any(|a| above.contains(a.id.as_str()))
            })
            .map(|l| l.id.clone())
            .collect();
        coverage.insert(pid.to_string(), covered);
    }
    coverage
}

fn check_mask_sides(
    before: &HashMap<String, HashSet<String>>,
    after: &HashMap<String, HashSet<String>>,
    layers: &[Layer],
    next_layers: &[Layer],
    action: &str,
) -> Result<(), OpsError> {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let kept: HashSet<&str> = next_layers.iter().map(|l| l.id.as_str()).collect();
    let order = paint_order(layers);
    let mut in_order: Vec<&Layer> = layers
        .iter()
        .filter(|l| kept.contains(l.id.as_str()))
        .collect();
    in_order.sort_by_key(|l| order.get(&l.id).copied().unwrap_or(usize::MAX));

    for (group_id, covered_before) in before {
        let Some(covered_after) = after.get(group_id) else {
            continue;
        };
        let moved = in_order
            .iter()
            .copied()
            .find(|l| covered_before.contains(&l.id) != covered_after.contains(&l.id));
        let Some(moved) = moved else {
            continue;
        };
        let group = by_id
            .get(group_id.as_str())
            .map(|g| label(g))
            .unwrap_or_else(|| label_id(group_id));
        let msg = if covered_before.contains(&moved.id) {
            format!(
                "Can't {action}: {} is above the mask of {group}, and this would move it below the mask, where the mask would stop covering it. Select layers on one side of the mask.",
                label(moved)
            )
        } else {
            format!(
                "Can't {action}: {} is below the mask of {group}, and this would move it above the mask, where the mask would cover it too. Select layers on one side of the mask.",
                label(moved)
            )
        };
        return Err(OpsError::Operation(msg));
    }
    Ok(())
}

/// Refuse a change when a mask would start or stop masking a layer.
pub fn check_masks(
    before: &BTreeMap<String, Option<String>>,
    after: &BTreeMap<String, Option<String>>,
    layers: &[Layer],
    action: &str,
    hint: &str,
) -> Result<(), OpsError> {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let mut ids: Vec<&str> = before.keys().map(String::as_str).collect();
    for k in after.keys() {
        if !before.contains_key(k) {
            ids.push(k.as_str());
        }
    }
    for id in ids {
        let b = before.get(id).and_then(|o| o.as_deref());
        let a = after.get(id).and_then(|o| o.as_deref());
        if b == a {
            continue;
        }
        let mask_name = by_id
            .get(id)
            .map(|l| label(l))
            .unwrap_or_else(|| label_id(id));
        let target_id = b.or(a).unwrap_or("");
        let masked_name = by_id
            .get(target_id)
            .map(|l| label(l))
            .unwrap_or_else(|| label_id(target_id));
        let msg = if b.is_some() {
            format!("Can't {action}: the mask {mask_name} would stop masking {masked_name}. {hint}")
        } else {
            format!(
                "Can't {action}: the mask {mask_name} would start masking {masked_name}. {hint}"
            )
        };
        return Err(OpsError::Operation(msg));
    }
    Ok(())
}

/// Refuse a change that would give a mask group a different mask (or none).
pub fn check_group_masks(
    before: &BTreeMap<String, Option<String>>,
    after: &BTreeMap<String, Option<String>>,
    layers: &[Layer],
    action: &str,
    removed: Option<&str>,
) -> Result<(), OpsError> {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    for (group_id, mask_id) in before {
        if removed == Some(group_id.as_str()) {
            continue;
        }
        let next = after.get(group_id).and_then(|o| o.as_deref());
        if next == mask_id.as_deref() {
            continue;
        }
        let group_name = by_id
            .get(group_id.as_str())
            .map(|g| label(g))
            .unwrap_or_else(|| label_id(group_id));
        let msg = if let Some(mid) = mask_id.as_deref() {
            let old_mask = by_id
                .get(mid)
                .map(|m| label(m))
                .unwrap_or_else(|| label_id(mid));
            if let Some(nid) = next {
                let new_mask = by_id
                    .get(nid)
                    .map(|m| label(m))
                    .unwrap_or_else(|| label_id(nid));
                format!(
                    "Can't {action}: the mask group {group_name} would use {new_mask} as its mask instead of {old_mask}."
                )
            } else {
                format!(
                    "Can't {action}: the mask group {group_name} would lose its mask {old_mask}."
                )
            }
        } else {
            let nid = next.unwrap_or("");
            let new_mask = by_id
                .get(nid)
                .map(|m| label(m))
                .unwrap_or_else(|| label_id(nid));
            format!(
                "Can't {action}: the mask group {group_name} would start using {new_mask} as its mask."
            )
        };
        return Err(OpsError::Operation(msg));
    }
    Ok(())
}

fn paint_is_visible(paint: &Paint) -> bool {
    match paint {
        Paint::Solid(raw) => {
            let value = raw.to_ascii_lowercase();
            if value == "none" || value == "transparent" {
                return false;
            }
            if value.starts_with('#') && value.len() == 5 {
                return value.as_bytes()[4] != b'0';
            }
            if value.starts_with('#') && value.len() == 9 {
                return u8::from_str_radix(&value[7..9], 16).unwrap_or(255) > 0;
            }
            true
        }
        Paint::Gradient(g) => g
            .stops
            .iter()
            .any(|s| paint_is_visible(&Paint::Solid(s.color.clone()))),
    }
}

/// Concise reason a group has visible box paint (`engine/boxHitTest.js visibleBoxStyleEffect`).
pub fn visible_box_style_effect(layer: &Layer) -> Option<&'static str> {
    let style = effective_box_style(layer);
    if style.fill_enabled && paint_is_visible(&style.fill) {
        return Some("has a fill");
    }
    if style.stroke_width.is_finite() && style.stroke_width > 0.0 && paint_is_visible(&style.stroke)
    {
        return Some("has a stroke");
    }
    None
}

/// What a group does to layers inside it beyond moving/rotating/scaling (`engine/grouping.js`).
pub fn group_effect(group: &Layer, masked_ids: &HashSet<String>) -> Option<&'static str> {
    if !group.animations.is_empty() {
        return Some("is animated");
    }
    if !group.visible {
        return Some("is hidden");
    }
    if (group.opacity - 1.0).abs() > 1e-12 {
        return Some("has opacity below 100%");
    }
    if group.blur != 0.0 {
        return Some("has blur");
    }
    if group.shadow.is_some() || group.shadows.as_ref().is_some_and(|s| !s.is_empty()) {
        return Some("has a shadow");
    }
    if group.blend_mode != "normal" && !group.blend_mode.is_empty() {
        return Some("has a blend mode");
    }
    if group.is_mask {
        return Some("is a mask");
    }
    if group.is_mask_group {
        return Some("is a mask group");
    }
    if masked_ids.contains(&group.id) {
        return Some("is masked");
    }
    if let Some(eff) = visible_box_style_effect(group) {
        return Some(eff);
    }
    if group.clip_content {
        return Some("clips its content");
    }
    if !group.playback_windows.is_empty() {
        return Some("has a play range");
    }
    None
}

fn rounded_box_contains_local_point(group: &Layer, local: Point) -> bool {
    const EPS: f64 = 1e-9;
    let style = effective_box_style(group);
    let width = style.width;
    let height = style.height;
    if !width.is_finite()
        || width <= 0.0
        || !height.is_finite()
        || height <= 0.0
        || local.x < -EPS
        || local.y < -EPS
        || local.x > width + EPS
        || local.y > height + EPS
    {
        return false;
    }
    let [tl, tr, br, bl] = resolved_corner_radii(&kino_geom::RectangleSpec {
        width,
        height,
        radius: style.radius,
        corner_radii: style.corner_radii,
    })
    .unwrap_or([0.0; 4]);
    let in_corner = |x: f64, y: f64, r: f64, cx: f64, cy: f64| -> bool {
        r <= 0.0 || (x - cx).powi(2) + (y - cy).powi(2) <= r * r + EPS * (r * r).max(1.0)
    };
    if local.x < tl && local.y < tl {
        return in_corner(local.x, local.y, tl, tl, tl);
    }
    if local.x > width - tr && local.y < tr {
        return in_corner(local.x, local.y, tr, width - tr, tr);
    }
    if local.x > width - br && local.y > height - br {
        return in_corner(local.x, local.y, br, width - br, height - br);
    }
    if local.x < bl && local.y > height - bl {
        return in_corner(local.x, local.y, bl, bl, height - bl);
    }
    true
}

// ---------------------------------------------------------------------------
// Reparenting & animation key re-baking (`engine/reparent.js`)
// ---------------------------------------------------------------------------

fn is_active_motion(anim: &Animation) -> bool {
    match anim {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            let has_pos = t.from.contains_key("x")
                || t.from.contains_key("y")
                || t.to.contains_key("x")
                || t.to.contains_key("y");
            has_pos
                && t.motion_path
                    .as_ref()
                    .is_some_and(|mp| !mp.points.is_empty())
        }
        _ => false,
    }
}

/// All animated property keys touched by any animation on `layer` (`engine/reparent.js`).
pub fn animated_keys(layer: &Layer) -> HashSet<String> {
    let mut keys = HashSet::new();
    let flat = flatten_animations(&layer.animations, false).unwrap_or_default();
    for anim in &flat {
        if let Animation::In(t) | Animation::Out(t) | Animation::Custom(t) = anim {
            for k in t.from.keys().chain(t.to.keys()) {
                keys.insert(k.clone());
            }
            if is_active_motion(anim) {
                keys.insert("x".to_string());
                keys.insert("y".to_string());
                if t.motion_path.as_ref().is_some_and(|mp| mp.align_to_path) {
                    keys.insert("rotation".to_string());
                }
            }
        }
    }
    keys
}

/// Auto-sized text saved with the box it is actually drawn in (`engine/reparent.js withDrawnBox`).
/// Returns `None` when auto-sized text animates its width or height.
pub fn with_drawn_box(layer: &Layer, fonts: Option<&FontRegistry>) -> Option<Layer> {
    if layer.layer_type != LayerType::Text || layer.text_resize == TextResize::Fixed {
        return Some(layer.clone());
    }
    let drawn = resize_text_layer_schema(layer, fonts);
    let dx = drawn.x - layer.x;
    let dy = drawn.y - layer.y;
    if dx == 0.0 && dy == 0.0 && drawn.width == layer.width && drawn.height == layer.height {
        return Some(layer.clone());
    }
    let anim_keys = animated_keys(layer);
    if anim_keys.contains("width") || anim_keys.contains("height") {
        return None;
    }
    let mut out = drawn;
    out.animations = layer
        .animations
        .iter()
        .map(|a| shift_animation(a, dx, dy))
        .collect();
    Some(out)
}

fn nearest_turn(rotation: f64, previous: f64) -> f64 {
    rotation + 360.0 * ((previous - rotation) / 360.0).round()
}

fn check_reparent_value(layer: &Layer, key: &str, value: f64) -> Result<f64, OpsError> {
    let rounded = if key == "x" || key == "y" {
        round6(value)
    } else {
        value
    };
    let (limit, what) = match key {
        "x" | "y" => (MAX_COORDINATE, "position"),
        "rotation" => (MAX_ROTATION, "rotation"),
        "skewX" => (MAX_SKEW, "skew"),
        _ => (MAX_SCALE, "scale"),
    };
    if !rounded.is_finite() || rounded.abs() > limit {
        return Err(OpsError::Operation(format!(
            "{} would need a {what} outside the supported range.",
            label(layer)
        )));
    }
    Ok(rounded)
}

fn map_motion_path_points(
    mp: &MotionPath,
    map_pos: &dyn Fn(Point) -> Result<Point, OpsError>,
    map_vec: &dyn Fn(Point) -> Point,
) -> Result<MotionPath, OpsError> {
    let mut out = mp.clone();
    out.points = mp
        .points
        .iter()
        .map(|pt| {
            let p = map_pos(Point::new(pt.x, pt.y))?;
            let inh = map_vec(Point::new(pt.in_handle.x, pt.in_handle.y));
            let outh = map_vec(Point::new(pt.out_handle.x, pt.out_handle.y));
            Ok(kino_schema::MotionPathPoint {
                x: p.x,
                y: p.y,
                in_handle: kino_schema::Handle2D { x: inh.x, y: inh.y },
                out_handle: kino_schema::Handle2D {
                    x: outh.x,
                    y: outh.y,
                },
            })
        })
        .collect::<Result<Vec<_>, OpsError>>()?;
    Ok(out)
}

/// Transform `layer` (and all its animated position/rotation/scale/motionPath keys) from its old
/// parent space into a new parent space related by `matrix` (`engine/reparent.js reparentLayer`).
pub fn reparent_layer(layer: &Layer, matrix: Affine2D, size: &Layer) -> Result<Layer, OpsError> {
    let width = size.width;
    let height = size.height;
    let [a0, b0, c0, d0, e, f] = matrix.0;
    let [a, b, c, d] = [
        snap_entry(a0),
        snap_entry(b0),
        snap_entry(c0),
        snap_entry(d0),
    ];
    let animated = animated_keys(layer);
    let same_shape = a == 1.0 && b == 0.0 && c == 0.0 && d == 1.0;
    let determinant = a * d - b * c;
    if determinant.abs() < 1e-12 {
        return Err(OpsError::Operation(format!(
            "a group around {} is scaled to zero.",
            label(layer)
        )));
    }

    if !same_shape && (animated.contains("width") || animated.contains("height")) {
        return Err(OpsError::Operation(format!(
            "{} animates its size, which can't stay in place when it moves into a rotated or scaled group.",
            label(layer)
        )));
    }

    let (px, py) = pivot_of(width, height, layer.anchor);
    let move_center = |x: f64, y: f64| -> (f64, f64) {
        (
            a * (x + px) + c * (y + py) + e - px,
            b * (x + px) + d * (y + py) + f - py,
        )
    };
    let straight = b == 0.0 && c == 0.0;
    let turned = a == 0.0 && d == 0.0;

    let reflected = if determinant < 0.0 { -1.0 } else { 1.0 };
    let stretch = a.hypot(b);
    let uniform = (a - reflected * d).abs() <= TOLERANCE * stretch.max(1.0)
        && (b + reflected * c).abs() <= TOLERANCE * stretch.max(1.0);
    let rotation = layer.rotation;
    let quarter_turn = ((rotation / 90.0) - (rotation / 90.0).round()).abs() < TOLERANCE;

    enum TurnRule {
        None,
        Uniform {
            angle: f64,
            reflected: f64,
            stretch: f64,
        },
        AxisAligned {
            turn: f64,
            along_x: f64,
            along_y: f64,
        },
    }

    let (turn_rule, base_rot, base_sx, base_sy, base_skew_x, clear_skew_y, transform_angle) =
        if same_shape {
            (
                TurnRule::None,
                rotation,
                layer.scale_x,
                layer.scale_y,
                layer.skew_x,
                false,
                0.0,
            )
        } else if uniform {
            let mut angle = b.atan2(a).to_degrees();
            if ((angle / 90.0) - (angle / 90.0).round()).abs() < TOLERANCE {
                angle = (angle / 90.0).round() * 90.0;
            }
            let r = tidy(angle + reflected * rotation);
            let sx = tidy(stretch * layer.scale_x);
            let sy = tidy(reflected * stretch * layer.scale_y);
            (
                TurnRule::Uniform {
                    angle,
                    reflected,
                    stretch,
                },
                r,
                sx,
                sy,
                layer.skew_x,
                false,
                angle,
            )
        } else if (straight || turned) && quarter_turn && !animated.contains("rotation") {
            let (stretch_x, stretch_y) = if straight { (a, d) } else { (b, -c) };
            let sideways = ((rotation / 90.0).round() as i64).abs() % 2 == 1;
            let (along_x, along_y) = if sideways {
                (stretch_y, stretch_x)
            } else {
                (stretch_x, stretch_y)
            };
            let turn = if straight { 0.0 } else { 90.0 };
            (
                TurnRule::AxisAligned {
                    turn,
                    along_x,
                    along_y,
                },
                tidy(rotation + turn),
                tidy(along_x * layer.scale_x),
                tidy(along_y * layer.scale_y),
                layer.skew_x,
                false,
                0.0,
            )
        } else {
            for key in ["rotation", "scaleX", "scaleY", "skewX", "skewY"] {
                if animated.contains(key) {
                    let kind = if key == "rotation" {
                        "rotation"
                    } else if key.starts_with("skew") {
                        "skew"
                    } else {
                        "scale"
                    };
                    return Err(OpsError::Operation(format!(
                        "{} animates its {kind}, which can't keep its look when it moves into a group that is stretched unevenly at an angle to it.",
                        label(layer)
                    )));
                }
            }
            if layer.scale_x == 0.0 || layer.scale_y == 0.0 {
                return Err(OpsError::Operation(format!(
                    "{} is scaled to zero. Reset its scale first.",
                    label(layer)
                )));
            }
            let mut sized = layer.clone();
            sized.width = width;
            sized.height = height;
            let composed = matrix.multiply(layer_matrix_of(&sized));
            let pose = transform_properties(composed, width, height, layer.anchor)
                .map_err(|e| OpsError::Operation(e.to_string()))?;
            (
                TurnRule::None,
                tidy(nearest_turn(pose.rotation, rotation)),
                tidy(pose.scale_x),
                tidy(pose.scale_y),
                tidy(pose.skew_x),
                layer.skew_y.is_some_and(|v| v != 0.0),
                0.0,
            )
        };

    let apply_turn = |key: &str, v: f64| -> Option<f64> {
        match turn_rule {
            TurnRule::None => None,
            TurnRule::Uniform {
                angle,
                reflected,
                stretch,
            } => match key {
                "rotation" => Some(tidy(angle + reflected * v)),
                "scaleX" => Some(tidy(stretch * v)),
                "scaleY" => Some(tidy(reflected * stretch * v)),
                _ => None,
            },
            TurnRule::AxisAligned {
                turn,
                along_x,
                along_y,
            } => match key {
                "rotation" => Some(tidy(v + turn)),
                "scaleX" => Some(tidy(along_x * v)),
                "scaleY" => Some(tidy(along_y * v)),
                _ => None,
            },
        }
    };

    let change_values =
        |values: &BTreeMap<String, Value>| -> Result<BTreeMap<String, Value>, OpsError> {
            let mut next = values.clone();
            let has_x = values.get("x").and_then(Value::as_f64);
            let has_y = values.get("y").and_then(Value::as_f64);
            if has_x.is_some() || has_y.is_some() {
                next.remove("x");
                next.remove("y");
                if straight {
                    if let Some(vx) = has_x {
                        next.insert("x".to_string(), Value::from(move_center(vx, 0.0).0));
                    }
                    if let Some(vy) = has_y {
                        next.insert("y".to_string(), Value::from(move_center(0.0, vy).1));
                    }
                } else if turned {
                    if let Some(vy) = has_y {
                        next.insert("x".to_string(), Value::from(move_center(0.0, vy).0));
                    }
                    if let Some(vx) = has_x {
                        next.insert("y".to_string(), Value::from(move_center(vx, 0.0).1));
                    }
                } else {
                    let x = match has_x {
                        Some(v) => v,
                        None => {
                            if animated.contains("x") {
                                return Err(OpsError::Operation(format!(
                                    "{} animates x and y in separate keyframes, which can't keep their path when it moves into a rotated group. Animate x and y together first.",
                                    label(layer)
                                )));
                            }
                            layer.x
                        }
                    };
                    let y = match has_y {
                        Some(v) => v,
                        None => {
                            if animated.contains("y") {
                                return Err(OpsError::Operation(format!(
                                    "{} animates x and y in separate keyframes, which can't keep their path when it moves into a rotated group. Animate x and y together first.",
                                    label(layer)
                                )));
                            }
                            layer.y
                        }
                    };
                    let (nx, ny) = move_center(x, y);
                    next.insert("x".to_string(), Value::from(nx));
                    next.insert("y".to_string(), Value::from(ny));
                }
            }
            for key in ["rotation", "scaleX", "scaleY"] {
                if let Some(v) = next.get(key).and_then(Value::as_f64)
                    && let Some(mapped) = apply_turn(key, v)
                {
                    next.insert(key.to_string(), Value::from(mapped));
                }
            }
            for key in ["x", "y", "rotation", "scaleX", "scaleY"] {
                if let Some(v) = next.get(key).and_then(Value::as_f64) {
                    let checked = check_reparent_value(layer, key, v)?;
                    next.insert(key.to_string(), Value::from(checked));
                }
            }
            Ok(next)
        };

    let map_pos = |pt: Point| -> Result<Point, OpsError> {
        let (nx, ny) = move_center(pt.x, pt.y);
        Ok(Point::new(
            check_reparent_value(layer, "x", nx)?,
            check_reparent_value(layer, "y", ny)?,
        ))
    };
    let map_vec = |pt: Point| -> Point { Point::new(a * pt.x + c * pt.y, b * pt.x + d * pt.y) };

    type ChangeValuesFn<'a> =
        dyn Fn(&BTreeMap<String, Value>) -> Result<BTreeMap<String, Value>, OpsError> + 'a;

    #[allow(clippy::too_many_arguments)]
    fn change_animation(
        anim: &Animation,
        layer: &Layer,
        same_shape: bool,
        uniform: bool,
        reflected: f64,
        transform_angle: f64,
        change_values: &ChangeValuesFn<'_>,
        map_pos: &dyn Fn(Point) -> Result<Point, OpsError>,
        map_vec: &dyn Fn(Point) -> Point,
    ) -> Result<Animation, OpsError> {
        match anim {
            Animation::Composed(comp) => {
                let mut next = comp.clone();
                next.animations = comp
                    .animations
                    .iter()
                    .map(|child| {
                        change_animation(
                            child,
                            layer,
                            same_shape,
                            uniform,
                            reflected,
                            transform_angle,
                            change_values,
                            map_pos,
                            map_vec,
                        )
                    })
                    .collect::<Result<Vec<_>, OpsError>>()?;
                Ok(Animation::Composed(next))
            }
            Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                let active = is_active_motion(anim);
                let mut from_vals = t.from.clone();
                let mut to_vals = t.to.clone();
                if active {
                    from_vals
                        .entry("x".to_string())
                        .or_insert_with(|| Value::from(layer.x));
                    from_vals
                        .entry("y".to_string())
                        .or_insert_with(|| Value::from(layer.y));
                    to_vals
                        .entry("x".to_string())
                        .or_insert_with(|| Value::from(layer.x));
                    to_vals
                        .entry("y".to_string())
                        .or_insert_with(|| Value::from(layer.y));
                }
                let mut next = t.clone();
                next.from = change_values(&from_vals)?;
                next.to = change_values(&to_vals)?;
                if let Some(ref mp) = t.motion_path {
                    let mut mapped = map_motion_path_points(mp, map_pos, map_vec)?;
                    if active && mp.align_to_path && !same_shape && uniform {
                        let off = reflected * mp.alignment_offset.unwrap_or(0.0) - transform_angle;
                        mapped.alignment_offset = if off == 0.0 { None } else { Some(off) };
                    }
                    next.motion_path = Some(mapped);
                }
                if let Some(ref keys) = t.keys {
                    next.keys = Some(
                        keys.iter()
                            .map(|k| {
                                let mut kc = k.clone();
                                kc.value = change_values(&k.value)?;
                                Ok(kc)
                            })
                            .collect::<Result<Vec<_>, OpsError>>()?,
                    );
                }
                Ok(match anim {
                    Animation::In(_) => Animation::In(next),
                    Animation::Out(_) => Animation::Out(next),
                    Animation::Custom(_) => Animation::Custom(next),
                    _ => unreachable!(),
                })
            }
            other => Ok(other.clone()),
        }
    }

    let (nx, ny) = move_center(layer.x, layer.y);
    let mut out = layer.clone();
    out.x = check_reparent_value(layer, "x", nx)?;
    out.y = check_reparent_value(layer, "y", ny)?;
    out.rotation = check_reparent_value(layer, "rotation", base_rot)?;
    out.scale_x = check_reparent_value(layer, "scaleX", base_sx)?;
    out.scale_y = check_reparent_value(layer, "scaleY", base_sy)?;
    out.skew_x = check_reparent_value(layer, "skewX", base_skew_x)?;
    if clear_skew_y {
        out.skew_y = Some(0.0);
    }
    out.animations = layer
        .animations
        .iter()
        .map(|a| {
            change_animation(
                a,
                layer,
                same_shape,
                uniform,
                reflected,
                transform_angle,
                &change_values,
                &map_pos,
                &map_vec,
            )
        })
        .collect::<Result<Vec<_>, OpsError>>()?;
    Ok(out)
}

/// Move `layer` into a new parent group space (`engine/grouping.js moveLayer`).
pub fn move_layer_space(
    layer: &Layer,
    matrix: Affine2D,
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
) -> Result<Layer, OpsError> {
    let source = with_drawn_box(layer, fonts).unwrap_or_else(|| layer.clone());
    let size = geometry_of(&source, scenes, fonts);
    reparent_layer(&source, matrix, &size)
}

// ---------------------------------------------------------------------------
// Group resizing (`engine/groupResize.js`)
// ---------------------------------------------------------------------------

fn is_even(across: f64, down: f64) -> bool {
    (across - down).abs() <= EVEN * across.abs().max(down.abs())
}

fn check_group_position(layer: &Layer, value: f64) -> Result<f64, OpsError> {
    let rounded = round6(value);
    if !rounded.is_finite() || rounded.abs() > MAX_COORDINATE {
        return Err(OpsError::Operation(format!(
            "Resizing the group would move {} outside the supported position range.",
            label(layer)
        )));
    }
    Ok(rounded)
}

fn check_group_dimension(layer: &Layer, value: f64) -> Result<f64, OpsError> {
    let rounded = ((value * 1e9).round() / 1e9).max(MIN_DIMENSION);
    if !rounded.is_finite() || rounded > MAX_DIMENSION {
        return Err(OpsError::Operation(format!(
            "Resizing the group would make {} larger than 65,536 pixels.",
            label(layer)
        )));
    }
    Ok(rounded)
}

fn check_group_scale(layer: &Layer, value: f64) -> Result<f64, OpsError> {
    let rounded = tidy(value);
    if !rounded.is_finite() || rounded.abs() > MAX_SCALE {
        return Err(OpsError::Operation(format!(
            "Resizing the group would scale {} past {MAX_SCALE}x.",
            label(layer)
        )));
    }
    Ok(rounded)
}

fn keeps_scale_shape(layer: &Layer) -> bool {
    let rest_x = layer.scale_x;
    let rest_y = layer.scale_y;
    let flat = flatten_animations(&layer.animations, false).unwrap_or_default();
    for anim in &flat {
        if let Animation::In(t) | Animation::Out(t) | Animation::Custom(t) = anim {
            for side in [&t.from, &t.to] {
                let sx = side.get("scaleX");
                let sy = side.get("scaleY");
                if sx.is_none() && sy.is_none() {
                    continue;
                }
                let (Some(vx), Some(vy)) = (sx.and_then(Value::as_f64), sy.and_then(Value::as_f64))
                else {
                    return false;
                };
                let sideways = vx * rest_y;
                let upright = vy * rest_x;
                if (sideways - upright).abs() > EVEN * sideways.abs().max(upright.abs()) {
                    return false;
                }
            }
        }
    }
    true
}

fn uneven_problem(layer: &Layer, is_component: bool) -> Option<String> {
    let animated = animated_keys(layer);
    if animated.contains("rotation") {
        return Some(format!("{} animates its rotation", label(layer)));
    }
    let quarters = layer.rotation / 90.0;
    let square = (quarters - quarters.round()).abs() < 1e-9;
    if !square
        && (animated.contains("scaleX") || animated.contains("scaleY"))
        && !keeps_scale_shape(layer)
    {
        return Some(format!(
            "{} animates its scale more one way than the other while rotated",
            label(layer)
        ));
    }
    let upright = square && (quarters.round() as i64) % 2 == 0;
    if !is_component && !upright && (animated.contains("width") || animated.contains("height")) {
        return Some(format!("{} animates its size while rotated", label(layer)));
    }
    None
}

fn stretch_layer_internal(
    original: &Layer,
    linear: [f64; 4],
    trans: [f64; 2],
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
    group: &Layer,
    own_values_only: bool,
) -> Result<(Layer, [f64; 2]), OpsError> {
    let [a, b, c, d] = linear;
    let [tx, ty] = trans;
    let mut layer = original.clone();
    if layer.layer_type == LayerType::Text && layer.text_resize != TextResize::Fixed {
        let anim_keys = animated_keys(&layer);
        if anim_keys.contains("width") || anim_keys.contains("height") {
            return Err(OpsError::Operation(format!(
                "{} sizes itself to its text and animates its width or height. Set its text sizing to Fixed before resizing the group.",
                label(&layer)
            )));
        }
        if let Some(drawn) = with_drawn_box(&layer, fonts) {
            layer = drawn;
        }
    }
    let box_geom = geometry_of(&layer, scenes, fonts);
    let width = box_geom.width;
    let height = box_geom.height;
    let scale_x = layer.scale_x;
    let scale_y = layer.scale_y;
    if scale_x == 0.0 || scale_y == 0.0 {
        return Err(OpsError::Operation(format!(
            "{} is scaled to zero. Reset its scale before resizing the group.",
            label(&layer)
        )));
    }
    let rotation = layer.rotation;
    let is_component = layer.layer_type == LayerType::Component;

    let (turn, slant, size_x, size_y) = if b.abs() < 1e-12 && c.abs() < 1e-12 && is_even(a, d) {
        (rotation, layer.skew_x, a, a)
    } else {
        if !own_values_only && let Some(reason) = uneven_problem(&layer, is_component) {
            return Err(OpsError::UnevenStretch {
                message: format!(
                    "Can't stretch {} more one way than the other: {reason}, which would then play differently. Drag a corner to resize it in proportion, or hold Control while dragging to resize only the group's box.",
                    label(group)
                ),
                reason,
            });
        }
        let mut zero_box = box_geom.clone();
        zero_box.x = 0.0;
        zero_box.y = 0.0;
        let [a0, b0, c0, d0, _, _] = layer_matrix_of(&zero_box).0;
        let top = [a * a0 + c * b0, b * a0 + d * b0];
        let side = [a * c0 + c * d0, b * c0 + d * d0];
        let mut turn = top[1].atan2(top[0]).to_degrees() - if scale_x < 0.0 { 180.0 } else { 0.0 };
        turn += 360.0 * ((rotation - turn) / 360.0).round();
        let rad = turn.to_radians();
        let (sin, cos) = rad.sin_cos();
        let top_len = top[0].hypot(top[1]) * scale_x.signum();
        let side_along = cos * side[0] + sin * side[1];
        let side_across = -sin * side[0] + cos * side[1];
        let sx = top_len / scale_x;
        let sy = side_across / scale_y;
        let slope = if is_component {
            side_along / top_len
        } else {
            side_along / (scale_x * sy)
        };
        let slant = (slope.atan().to_degrees() * 1e9).round() / 1e9;
        if slant.abs() > MAX_SKEW {
            return Err(OpsError::Operation(format!(
                "Resizing the group that much would slant {} past the supported skew.",
                label(&layer)
            )));
        }
        (turn, slant, sx, sy)
    };
    if !size_x.is_finite() || size_x <= 0.0 || !size_y.is_finite() || size_y <= 0.0 {
        return Err(OpsError::Operation(format!(
            "Resizing the group would flip {}.",
            label(&layer)
        )));
    }

    let new_width = if is_component {
        width
    } else {
        check_group_dimension(&layer, width * size_x)?
    };
    let new_height = if is_component {
        height
    } else {
        check_group_dimension(&layer, height * size_y)?
    };
    let offset_x = (a * width + c * height - new_width) / 2.0 + tx;
    let offset_y = (b * width + d * height - new_height) / 2.0 + ty;
    let turn_by = turn - rotation;
    let width_ratio = new_width / width;
    let height_ratio = new_height / height;

    let map_val = |key: &str, v: f64| -> Result<f64, OpsError> {
        match key {
            "x" => check_group_position(&layer, a * v + c * layer.y + offset_x),
            "y" => check_group_position(&layer, b * layer.x + d * v + offset_y),
            "rotation" => {
                let r = ((v + turn_by) * 1e9).round() / 1e9;
                if !r.is_finite() || r.abs() > MAX_ROTATION {
                    return Err(OpsError::Operation(format!(
                        "Resizing would turn {} past the supported rotation range.",
                        label(&layer)
                    )));
                }
                Ok(r)
            }
            "scaleX" if is_component => check_group_scale(&layer, v * size_x),
            "scaleY" if is_component => check_group_scale(&layer, v * size_y),
            "width" if !is_component => check_group_dimension(&layer, v * width_ratio),
            "height" if !is_component => check_group_dimension(&layer, v * height_ratio),
            _ => Ok(v),
        }
    };

    let map_pos = |pt: Point| -> Result<Point, OpsError> {
        Ok(Point::new(
            check_group_position(&layer, a * pt.x + c * pt.y + offset_x)?,
            check_group_position(&layer, b * pt.x + d * pt.y + offset_y)?,
        ))
    };
    let map_vec = |pt: Point| -> Point { Point::new(a * pt.x + c * pt.y, b * pt.x + d * pt.y) };

    fn map_anim(
        anim: &Animation,
        layer: &Layer,
        map_val: &dyn Fn(&str, f64) -> Result<f64, OpsError>,
        map_pos: &dyn Fn(Point) -> Result<Point, OpsError>,
        map_vec: &dyn Fn(Point) -> Point,
    ) -> Result<Animation, OpsError> {
        match anim {
            Animation::Composed(comp) => {
                let mut next = comp.clone();
                next.animations = comp
                    .animations
                    .iter()
                    .map(|c| map_anim(c, layer, map_val, map_pos, map_vec))
                    .collect::<Result<Vec<_>, OpsError>>()?;
                Ok(Animation::Composed(next))
            }
            Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                let active = is_active_motion(anim);
                let update_side = |side: &BTreeMap<String, Value>,
                                   skip_pos: bool|
                 -> Result<BTreeMap<String, Value>, OpsError> {
                    let mut out = side.clone();
                    for (k, v) in side {
                        if skip_pos && (k == "x" || k == "y") {
                            continue;
                        }
                        if let Some(num) = v.as_f64() {
                            out.insert(k.clone(), Value::from(map_val(k, num)?));
                        }
                    }
                    Ok(out)
                };
                let mut next = t.clone();
                next.from = update_side(&t.from, active)?;
                next.to = update_side(&t.to, active)?;
                if active {
                    let sx = t.from.get("x").and_then(Value::as_f64).unwrap_or(layer.x);
                    let sy = t.from.get("y").and_then(Value::as_f64).unwrap_or(layer.y);
                    let ex = t.to.get("x").and_then(Value::as_f64).unwrap_or(layer.x);
                    let ey = t.to.get("y").and_then(Value::as_f64).unwrap_or(layer.y);
                    let ms = map_pos(Point::new(sx, sy))?;
                    let me = map_pos(Point::new(ex, ey))?;
                    next.from.insert("x".to_string(), Value::from(ms.x));
                    next.from.insert("y".to_string(), Value::from(ms.y));
                    next.to.insert("x".to_string(), Value::from(me.x));
                    next.to.insert("y".to_string(), Value::from(me.y));
                }
                if let Some(ref mp) = t.motion_path {
                    next.motion_path = Some(map_motion_path_points(mp, map_pos, map_vec)?);
                }
                if let Some(ref keys) = t.keys {
                    next.keys = Some(
                        keys.iter()
                            .map(|k| {
                                let mut kc = k.clone();
                                kc.value = update_side(&k.value, false)?;
                                Ok(kc)
                            })
                            .collect::<Result<Vec<_>, OpsError>>()?,
                    );
                }
                Ok(match anim {
                    Animation::In(_) => Animation::In(next),
                    Animation::Out(_) => Animation::Out(next),
                    Animation::Custom(_) => Animation::Custom(next),
                    _ => unreachable!(),
                })
            }
            other => Ok(other.clone()),
        }
    }

    let mut out = layer.clone();
    out.x = map_val("x", layer.x)?;
    out.y = map_val("y", layer.y)?;
    out.rotation = map_val("rotation", rotation)?;
    out.skew_x = slant;
    if !own_values_only {
        out.animations = layer
            .animations
            .iter()
            .map(|a| map_anim(a, &layer, &map_val, &map_pos, &map_vec))
            .collect::<Result<Vec<_>, OpsError>>()?;
    }
    if is_component {
        out.scale_x = map_val("scaleX", scale_x)?;
        out.scale_y = map_val("scaleY", scale_y)?;
    } else {
        out.width = new_width;
        out.height = new_height;
    }
    if layer.layer_type == LayerType::Path && layer.path_bounds.is_none() {
        out.path_bounds = Some(PathBounds {
            x: None,
            y: None,
            width,
            height,
        });
    }
    if layer.layer_type == LayerType::Text && layer.text_resize != TextResize::Fixed {
        out.text_resize = TextResize::Fixed;
    }
    Ok((out, [size_x, size_y]))
}

#[allow(clippy::too_many_arguments)]
fn stretch_children(
    layers: &[Layer],
    group_id: &str,
    across: f64,
    down: f64,
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
    group: &Layer,
    changes: &mut Vec<Layer>,
) -> Result<(), OpsError> {
    let mut children: HashMap<Option<&str>, Vec<&Layer>> = HashMap::new();
    for layer in layers {
        children
            .entry(layer.parent_id.as_deref())
            .or_default()
            .push(layer);
    }
    let mut visited = HashSet::new();
    visited.insert(group_id.to_string());

    #[allow(clippy::too_many_arguments)]
    fn visit(
        parent_id: &str,
        x: f64,
        y: f64,
        children: &HashMap<Option<&str>, Vec<&Layer>>,
        visited: &mut HashSet<String>,
        scenes: &[Scene],
        fonts: Option<&FontRegistry>,
        group: &Layer,
        changes: &mut Vec<Layer>,
    ) -> Result<(), OpsError> {
        if (x - 1.0).abs() < 1e-12 && (y - 1.0).abs() < 1e-12 {
            return Ok(());
        }
        if let Some(kids) = children.get(&Some(parent_id)) {
            for layer in kids {
                if layer.layer_type == LayerType::Audio || !visited.insert(layer.id.clone()) {
                    continue;
                }
                let (changed, inner) = stretch_layer_internal(
                    layer,
                    [x, 0.0, 0.0, y],
                    [0.0, 0.0],
                    scenes,
                    fonts,
                    group,
                    false,
                )?;
                let is_group = layer.layer_type == LayerType::Group;
                changes.push(changed);
                if is_group {
                    visit(
                        &layer.id, inner[0], inner[1], children, visited, scenes, fonts, group,
                        changes,
                    )?;
                }
            }
        }
        Ok(())
    }

    visit(
        group_id,
        across,
        down,
        &children,
        &mut visited,
        scenes,
        fonts,
        group,
        changes,
    )
}

/// Apply a parent-space affine map to one target's design values and stretch its children
/// (`engine/groupResize.js stretchLayerBy`).
pub fn stretch_layer_by(
    layers: &[Layer],
    layer_id: &str,
    matrix: Affine2D,
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
) -> Result<Vec<Layer>, OpsError> {
    let layer = layers
        .iter()
        .find(|l| l.id == layer_id)
        .filter(|l| l.layer_type != LayerType::Audio)
        .ok_or_else(|| OpsError::Operation(format!("Visual layer {layer_id} was not found.")))?;
    if !matrix.is_finite() {
        return Err(OpsError::Operation(
            "A stretch needs a finite affine matrix.".to_string(),
        ));
    }
    let m = matrix.0;
    let (changed, inner) = stretch_layer_internal(
        layer,
        [m[0], m[1], m[2], m[3]],
        [m[4], m[5]],
        scenes,
        fonts,
        layer,
        true,
    )?;
    let mut changes = vec![changed];
    if layer.layer_type == LayerType::Group {
        stretch_children(
            layers,
            &layer.id,
            inner[0],
            inner[1],
            scenes,
            fonts,
            layer,
            &mut changes,
        )?;
    }
    Ok(changes)
}

/// Resize a group to `(x, y, width, height)` in its parent space, scaling children in proportion
/// (or keeping children stationary when `scale_children == false`) (`engine/groupResize.js`).
pub fn resize_group(
    layers: &[Layer],
    group_id: &str,
    new_box: (f64, f64, f64, f64),
    scale_children: bool,
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
) -> Result<Vec<Layer>, OpsError> {
    let group = layers
        .iter()
        .find(|l| l.id == group_id && l.layer_type == LayerType::Group)
        .ok_or_else(|| OpsError::Operation(format!("Group {group_id} was not found.")))?;
    let (bx, by, bw, bh) = new_box;
    if !bx.is_finite() || !by.is_finite() || !bw.is_finite() || !bh.is_finite() {
        return Err(OpsError::Operation(
            "The group's new box dimensions must be finite numbers.".to_string(),
        ));
    }
    let mut resized = group.clone();
    resized.x = check_group_position(group, bx)?;
    resized.y = check_group_position(group, by)?;
    resized.width = check_group_dimension(group, bw)?;
    resized.height = check_group_dimension(group, bh)?;

    let mut changes = vec![resized.clone()];
    if !scale_children {
        let to_resized = layer_matrix_of(&resized).inverse().ok_or_else(|| {
            OpsError::Operation(format!(
                "{} is scaled to zero. Reset its scale before resizing it.",
                label(group)
            ))
        })?;
        let corner = to_resized
            .multiply(layer_matrix_of(group))
            .transform_point(0.0, 0.0);
        for child in layers.iter().filter(|l| {
            l.parent_id.as_deref() == Some(group.id.as_str()) && l.layer_type != LayerType::Audio
        }) {
            let mut moved = child.clone();
            moved.x = check_group_position(child, child.x + corner.x)?;
            moved.y = check_group_position(child, child.y + corner.y)?;
            moved.animations = child
                .animations
                .iter()
                .map(|a| shift_animation(a, corner.x, corner.y))
                .collect();
            changes.push(moved);
        }
        return Ok(changes);
    }

    stretch_children(
        layers,
        &group.id,
        resized.width / group.width,
        resized.height / group.height,
        scenes,
        fonts,
        group,
        &mut changes,
    )?;
    Ok(changes)
}

// ---------------------------------------------------------------------------
// Group and Ungroup (`engine/grouping.js`)
// ---------------------------------------------------------------------------

fn missing_layer_error(
    document: &Document,
    scene: &Scene,
    layer_id: &str,
    action: &str,
) -> OpsError {
    let opts = ExpandComponentsOptions {
        camera: false,
        ..Default::default()
    };
    if let Ok(expanded) = expand_components(document, &scene.id, &opts)
        && let Some(drawn) = expanded.layers.iter().find(|l| l.id == layer_id)
        && let Some(owner_id) = component_meta_str(drawn, "componentOwnerId")
    {
        let owner_name = scene
            .layers
            .iter()
            .find(|l| l.id == owner_id)
            .map(label)
            .unwrap_or_else(|| label_id(owner_id));
        return OpsError::Operation(format!(
            "Can't {action}: {} is part of the component instance {owner_name}. Edit the main component, or detach the instance first.",
            label(drawn)
        ));
    }
    OpsError::Operation(format!("Layer {layer_id} was not found."))
}

/// Result of `group_layers`.
#[derive(Debug, Clone)]
pub struct GroupLayersResult {
    pub layers: Vec<Layer>,
    pub group_id: String,
}

/// Group layers of a scene without changing their visual appearance (`engine/grouping.js`).
pub fn group_layers(
    document: &Document,
    scene_id: &str,
    layer_ids: &[String],
    name: Option<&str>,
    group_id: Option<&str>,
    fonts: Option<&FontRegistry>,
) -> Result<GroupLayersResult, OpsError> {
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;
    let layers = &scene.layers;
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    if layer_ids.is_empty() {
        return Err(OpsError::Operation(
            "Can't group: select at least one layer.".to_string(),
        ));
    }
    for id in layer_ids {
        if !by_id.contains_key(id.as_str()) {
            return Err(missing_layer_error(document, scene, id, "group"));
        }
    }
    let gid = group_id
        .map(String::from)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    if document
        .scenes
        .iter()
        .any(|s| s.layers.iter().any(|l| l.id == gid))
    {
        return Err(OpsError::Operation(format!(
            "Can't group: layer ID {gid} is already used."
        )));
    }

    // 1. Roots in paint order.
    let selected: HashSet<&str> = layer_ids.iter().map(String::as_str).collect();
    let order = paint_order(layers);
    let mut roots: Vec<&Layer> = layers
        .iter()
        .filter(|l| {
            selected.contains(l.id.as_str())
                && !ancestors_of(l, &by_id)
                    .iter()
                    .any(|a| selected.contains(a.id.as_str()))
        })
        .collect();
    roots.sort_by_key(|l| order.get(&l.id).copied().unwrap_or(usize::MAX));

    // 2. Top-most selected layer determines parent & stacking slot.
    let topmost = *roots.last().unwrap();
    let parent = topmost
        .parent_id
        .as_deref()
        .and_then(|pid| by_id.get(pid).copied());
    let parent_id = parent.map(|p| p.id.clone());

    // 3. Check leaving / entering groups for visual effects.
    let masks = mask_targets(layers);
    let masked_ids: HashSet<String> = masks.values().flatten().cloned().collect();
    let mut new_chain: Vec<&Layer> = Vec::new();
    if let Some(p) = parent {
        new_chain.push(p);
        new_chain.extend(ancestors_of(p, &by_id));
    }
    for root in &roots {
        let cur_pid = root
            .parent_id
            .as_deref()
            .and_then(|pid| by_id.get(pid).map(|p| p.id.as_str()));
        if cur_pid == parent_id.as_deref() {
            continue;
        }
        let old_chain = ancestors_of(root, &by_id);
        let shared = old_chain
            .iter()
            .find(|o| new_chain.iter().any(|n| n.id == o.id))
            .map(|l| l.id.as_str());
        let leaving: &[&Layer] = match shared {
            Some(sid) => &old_chain[..old_chain.iter().position(|x| x.id == sid).unwrap()],
            None => &old_chain[..],
        };
        let entering: &[&Layer] = match shared {
            Some(sid) => &new_chain[..new_chain.iter().position(|x| x.id == sid).unwrap()],
            None => &new_chain[..],
        };
        for (groups, verb) in [(leaving, "leave"), (entering, "move into")] {
            for group in groups {
                if let Some(eff) = group_effect(group, &masked_ids) {
                    return Err(OpsError::Operation(format!(
                        "Can't group: {} would {verb} {}, which {eff}, and that would change how it looks. Select layers that share that group instead.",
                        label(root),
                        label(group)
                    )));
                }
            }
        }
    }

    // Mask group's own mask cannot be grouped inside it.
    if let Some(pm) = mask_of_group(parent, layers)
        && roots.iter().any(|r| r.id == pm.id)
    {
        return Err(OpsError::Operation(format!(
            "Can't group: {} is the mask of the mask group {} and must stay its bottom layer. Group the mask group instead.",
            label(pm),
            label(parent.unwrap())
        )));
    }

    // 4. Bounding box in new group's parent space.
    let parent_world = parent
        .map(|p| world_matrix_of(p, layers))
        .unwrap_or(Affine2D::IDENTITY);
    let from_parent_world = parent_world.inverse().ok_or_else(|| {
        OpsError::Operation(format!(
            "Can't group: {} is scaled to zero.",
            label(parent.unwrap())
        ))
    })?;

    let mut to_parent: HashMap<&str, Affine2D> = HashMap::new();
    for root in &roots {
        let cur_pid = root
            .parent_id
            .as_deref()
            .and_then(|pid| by_id.get(pid).map(|p| p.id.as_str()));
        let mat = if cur_pid == parent_id.as_deref() {
            Affine2D::IDENTITY
        } else {
            from_parent_world.multiply(parent_matrix_of(root, layers))
        };
        to_parent.insert(root.id.as_str(), mat);
    }

    let mut corners = Vec::new();
    for root in roots.iter().filter(|r| r.layer_type != LayerType::Audio) {
        let box_geom = geometry_of(root, &document.scenes, fonts);
        let mat = to_parent[root.id.as_str()].multiply(layer_matrix_of(&box_geom));
        for (cx, cy) in [
            (0.0, 0.0),
            (box_geom.width, 0.0),
            (0.0, box_geom.height),
            (box_geom.width, box_geom.height),
        ] {
            corners.push(mat.transform_point(cx, cy));
        }
    }
    if corners.is_empty() {
        return Err(OpsError::Operation(
            "Can't group: audio layers have no place on the canvas to group.".to_string(),
        ));
    }

    let min_x = corners.iter().map(|p| p.x).fold(f64::INFINITY, f64::min);
    let max_x = corners
        .iter()
        .map(|p| p.x)
        .fold(f64::NEG_INFINITY, f64::max);
    let min_y = corners.iter().map(|p| p.y).fold(f64::INFINITY, f64::min);
    let max_y = corners
        .iter()
        .map(|p| p.y)
        .fold(f64::NEG_INFINITY, f64::max);

    let left = snap_edge(min_x);
    let top = snap_edge(min_y);
    let width = snap_edge(max_x - left).max(MIN_DIMENSION);
    let height = snap_edge(max_y - top).max(MIN_DIMENSION);
    if width > MAX_DIMENSION || height > MAX_DIMENSION {
        return Err(OpsError::Operation(
            "Can't group: the selection is larger than the 65,536-pixel limit for a group."
                .to_string(),
        ));
    }
    if left.abs() > MAX_COORDINATE || top.abs() > MAX_COORDINATE {
        return Err(OpsError::Operation(
            "Can't group: the selection is outside the supported position range.".to_string(),
        ));
    }

    let mut group = create_layer_with_id(LayerType::Group, &gid);
    group.name = name.unwrap_or("Group").to_string();
    group.parent_id = parent_id;
    group.x = left;
    group.y = top;
    group.width = width;
    group.height = height;

    // 5. Reparent roots into group.
    let into_group = Affine2D::translate(-left, -top);
    let mut moved: HashMap<String, Layer> = HashMap::new();
    for root in &roots {
        let mat = into_group.multiply(to_parent[root.id.as_str()]);
        let mut reparented = move_layer_space(root, mat, &document.scenes, fonts)
            .map_err(|e| OpsError::Operation(format!("Can't group: {e}")))?;
        reparented.parent_id = Some(gid.clone());
        moved.insert(root.id.clone(), reparented);
    }

    let mut next = Vec::with_capacity(layers.len() + 1);
    for layer in layers {
        if layer.id == topmost.id {
            next.push(group.clone());
            for root in &roots {
                next.push(moved.get(&root.id).unwrap().clone());
            }
        } else if !moved.contains_key(&layer.id) {
            next.push(layer.clone());
        }
    }

    // 6. Validate masks.
    check_masks(
        &masks,
        &mask_targets(&next),
        layers,
        "group",
        "Select the mask and the layer it masks together.",
    )?;
    check_group_masks(
        &group_masks(layers),
        &group_masks(&next),
        layers,
        "group",
        None,
    )?;
    check_mask_sides(
        &mask_group_coverage(layers),
        &mask_group_coverage(&next),
        layers,
        &next,
        "group",
    )?;

    Ok(GroupLayersResult {
        layers: next,
        group_id: gid,
    })
}

fn with_group_windows(group: &Layer, child: &Layer) -> Result<Vec<PlaybackWindow>, OpsError> {
    let mut windows = group.playback_windows.clone();
    for w in &child.playback_windows {
        if let Some(same) = windows.iter_mut().find(|item| {
            item.start == w.start && item.end == w.end && item.visibility == w.visibility
        }) {
            same.hold |= w.hold;
        } else {
            windows.push(w.clone());
        }
    }
    if windows.len() > MAX_PLAYBACK_WINDOWS {
        return Err(OpsError::Operation(format!(
            "Can't ungroup {}: {} would have more than {MAX_PLAYBACK_WINDOWS} play ranges.",
            label(group),
            label(child)
        )));
    }
    Ok(windows)
}

fn clip_changes_nothing(
    group: &Layer,
    layers: &[Layer],
    scenes: &[Scene],
    fonts: Option<&FontRegistry>,
) -> bool {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let Some(group_space) = world_matrix_of(group, layers).inverse() else {
        return false;
    };
    layers
        .iter()
        .filter(|l| ancestors_of(l, &by_id).iter().any(|a| a.id == group.id))
        .all(|layer| {
            if !layer.animations.is_empty()
                || layer.shadow.is_some()
                || layer.shadows.as_ref().is_some_and(|s| !s.is_empty())
                || layer.blur != 0.0
            {
                return false;
            }
            if layer.layer_type == LayerType::Audio
                || (layer.layer_type == LayerType::Group
                    && visible_box_style_effect(layer).is_none())
            {
                return true;
            }
            let style = effective_box_style(layer);
            let box_geom = geometry_of(&style, scenes, fonts);
            let margin = if style.stroke_width > 0.0 {
                style.stroke_width
                    * match style.stroke_align {
                        StrokeAlign::Center => 0.5,
                        StrokeAlign::Outside => 1.0,
                        StrokeAlign::Inside => 0.0,
                    }
            } else {
                0.0
            };
            let mat = group_space.multiply(world_matrix_of(&box_geom, layers));
            let ends = [
                (-margin, -margin),
                (box_geom.width + margin, -margin),
                (-margin, box_geom.height + margin),
                (box_geom.width + margin, box_geom.height + margin),
            ];
            ends.iter()
                .all(|&(x, y)| rounded_box_contains_local_point(group, mat.transform_point(x, y)))
        })
}

fn ungroup_one(
    document: &Document,
    layers: &[Layer],
    group: &Layer,
    fonts: Option<&FontRegistry>,
) -> Result<(Vec<Layer>, Vec<String>), OpsError> {
    let name = label(group);
    let box_eff = visible_box_style_effect(group);
    if !group.animations.is_empty()
        || group.shadow.is_some()
        || group.shadows.as_ref().is_some_and(|s| !s.is_empty())
        || group.blur != 0.0
        || (group.opacity - 1.0).abs() > 1e-12
        || (group.blend_mode != "normal" && !group.blend_mode.is_empty())
        || group.is_mask
        || box_eff.is_some()
    {
        let mask_hint = if group.is_mask_group {
            " To remove only its mask and keep the group, use Remove mask."
        } else {
            ""
        };
        return Err(OpsError::Operation(format!(
            "Can't ungroup {name}: remove the group's animations and appearance effects (opacity, blur, shadow, blend mode, mask, fill or stroke) first.{mask_hint}"
        )));
    }
    if group.clip_content && !clip_changes_nothing(group, layers, &document.scenes, fonts) {
        return Err(OpsError::Operation(format!(
            "Can't ungroup {name}: it clips layers that reach past its edges or move. Hold Control while dragging a corner to make the group bigger than its layers, then ungroup."
        )));
    }

    let into = layer_matrix_of(group);
    let parent_id = group.parent_id.clone();
    let removed_mask_id = mask_of_group(Some(group), layers).map(|m| m.id.clone());

    let mut moved: Vec<Layer> = Vec::new();
    let mut moved_ids: HashSet<String> = HashSet::new();
    for child in layers
        .iter()
        .filter(|l| l.parent_id.as_deref() == Some(group.id.as_str()))
    {
        let mut props = move_layer_space(child, into, &document.scenes, fonts)
            .map_err(|e| OpsError::Operation(format!("Can't ungroup {name}: {e}")))?;
        props.parent_id = parent_id.clone();
        if !group.visible {
            props.visible = false;
        }
        props.playback_windows = with_group_windows(group, child)?;
        if removed_mask_id.as_deref() == Some(child.id.as_str()) {
            props.is_mask = false;
        }
        moved_ids.insert(child.id.clone());
        moved.push(props);
    }

    let child_ids: Vec<String> = moved.iter().map(|l| l.id.clone()).collect();
    let mut next = Vec::with_capacity(layers.len().saturating_sub(1));
    for layer in layers {
        if layer.id == group.id {
            next.extend(moved.iter().cloned());
        } else if !moved_ids.contains(&layer.id) {
            next.push(layer.clone());
        }
    }

    let masks = mask_targets(layers);
    for (mask_id, target) in &masks {
        if target.as_deref() == Some(group.id.as_str()) {
            let mask_name = layers
                .iter()
                .find(|l| &l.id == mask_id)
                .map(label)
                .unwrap_or_else(|| label_id(mask_id));
            return Err(OpsError::Operation(format!(
                "Can't ungroup {name}: the mask {mask_name} masks the whole group. Remove the mask or keep the group."
            )));
        }
    }
    check_masks(
        &masks,
        &mask_targets(&next),
        layers,
        &format!("ungroup {name}"),
        "Give the mask a layer to mask inside the group first.",
    )?;
    check_group_masks(
        &group_masks(layers),
        &group_masks(&next),
        layers,
        &format!("ungroup {name}"),
        Some(&group.id),
    )?;
    Ok((next, child_ids))
}

/// Result of `ungroup_layers`.
#[derive(Debug, Clone)]
pub struct UngroupLayersResult {
    pub layers: Vec<Layer>,
    pub child_ids: Vec<String>,
}

/// Ungroup one or more groups without changing their children's appearance (`engine/grouping.js`).
pub fn ungroup_layers(
    document: &Document,
    scene_id: &str,
    group_ids: &[String],
    fonts: Option<&FontRegistry>,
) -> Result<UngroupLayersResult, OpsError> {
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;
    if group_ids.is_empty() {
        return Err(OpsError::Operation(
            "Can't ungroup: select a group.".to_string(),
        ));
    }
    let by_id: HashMap<&str, &Layer> = scene.layers.iter().map(|l| (l.id.as_str(), l)).collect();
    for gid in group_ids {
        let Some(layer) = by_id.get(gid.as_str()).copied() else {
            return Err(missing_layer_error(document, scene, gid, "ungroup"));
        };
        if layer.layer_type == LayerType::Component {
            return Err(OpsError::Operation(format!(
                "Can't ungroup {}: it is a component instance. Detach it first.",
                label(layer)
            )));
        }
        if layer.layer_type != LayerType::Group {
            return Err(OpsError::Operation(format!(
                "Can't ungroup {}: it is not a group.",
                label(layer)
            )));
        }
    }

    let mut unique: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for gid in group_ids {
        if seen.insert(gid.clone()) {
            unique.push(gid.clone());
        }
    }
    unique.sort_by_key(|gid| ancestors_of(by_id[gid.as_str()], &by_id).len());

    let mut layers = scene.layers.clone();
    let mut child_ids = Vec::new();
    for gid in &unique {
        let group = layers.iter().find(|l| &l.id == gid).cloned().unwrap();
        let (next, kids) = ungroup_one(document, &layers, &group, fonts)?;
        layers = next;
        child_ids.extend(kids);
    }
    let remaining: HashSet<&str> = layers.iter().map(|l| l.id.as_str()).collect();
    child_ids.retain(|id| remaining.contains(id.as_str()));
    Ok(UngroupLayersResult { layers, child_ids })
}

// ---------------------------------------------------------------------------
// Layer order, reparent move, and visibility/lock flags (`engine/layerOrder.js`)
// ---------------------------------------------------------------------------

const SPACE_KEYS: &[&str] = &[
    "x", "y", "width", "height", "rotation", "scaleX", "scaleY", "skewX", "skewY",
];

fn moves_its_layers(group: &Layer) -> bool {
    let keys = animated_keys(group);
    SPACE_KEYS.iter().any(|k| keys.contains(*k))
}

fn parent_key<'a>(layer: &'a Layer, by_id: &HashMap<&str, &Layer>) -> Option<&'a str> {
    layer
        .parent_id
        .as_deref()
        .filter(|pid| by_id.contains_key(pid))
}

fn roots_of<'a>(
    layers: &'a [Layer],
    layer_ids: &[String],
    by_id: &HashMap<&str, &'a Layer>,
) -> Vec<&'a Layer> {
    let chosen: HashSet<&str> = layer_ids.iter().map(String::as_str).collect();
    let order = paint_order(layers);
    let mut roots: Vec<&Layer> = layers
        .iter()
        .filter(|l| {
            chosen.contains(l.id.as_str())
                && !ancestors_of(l, by_id)
                    .iter()
                    .any(|a| chosen.contains(a.id.as_str()))
        })
        .collect();
    roots.sort_by_key(|l| order.get(&l.id).copied().unwrap_or(usize::MAX));
    roots
}

fn same_order(before: &[Layer], after: &[Layer]) -> bool {
    before.len() == after.len()
        && before
            .iter()
            .zip(after.iter())
            .all(|(a, b)| a.id == b.id && a.parent_id == b.parent_id)
}

fn check_mask_group_sides_move(
    before: &[Layer],
    after: &[Layer],
    moved_ids: &HashSet<String>,
    action: &str,
    mask_asked: bool,
) -> Result<(), OpsError> {
    let covered_before_map = mask_group_coverage(before);
    let covered_after_map = mask_group_coverage(after);
    let by_id_before: HashMap<&str, &Layer> = before.iter().map(|l| (l.id.as_str(), l)).collect();
    let by_id_after: HashMap<&str, &Layer> = after.iter().map(|l| (l.id.as_str(), l)).collect();
    let order = paint_order(before);
    let mut in_order: Vec<&Layer> = after.iter().collect();
    in_order.sort_by_key(|l| order.get(&l.id).copied().unwrap_or(usize::MAX));

    for (group_id, covered_before) in &covered_before_map {
        let Some(covered_after) = covered_after_map.get(group_id) else {
            continue;
        };
        let group = by_id_before[group_id.as_str()];
        let group_mask = mask_of_group(Some(group), before).unwrap();
        for layer in &in_order {
            let inside_after = ancestors_of(layer, &by_id_after)
                .iter()
                .any(|a| a.id == *group_id);
            if !inside_after {
                continue;
            }
            let stayed = by_id_before.get(layer.id.as_str()).is_some_and(|b| {
                ancestors_of(b, &by_id_before)
                    .iter()
                    .any(|a| a.id == *group_id)
            });
            let was_covered = if stayed {
                covered_before.contains(&layer.id)
            } else {
                true
            };
            if was_covered == covered_after.contains(&layer.id) {
                continue;
            }
            if mask_asked && !was_covered {
                continue;
            }
            if moved_ids.contains(&group_mask.id) {
                return Err(OpsError::Operation(format!(
                    "Can't {action}: {} is the mask of the mask group {} and stays below the layers it masks. Move the other layers instead, or drag a layer out of the mask group to stop masking it.",
                    label(group_mask),
                    label(group)
                )));
            }
            let below = format!(
                "Can't {action}: {} would go below {}, the mask of {}, where the mask doesn't cover it.",
                label(layer),
                label(group_mask),
                label(group)
            );
            let msg = if !stayed {
                format!("{below} Drop it above the mask instead.")
            } else if was_covered {
                format!(
                    "{below} Keep it above the mask, or drag it out of the mask group to stop masking it."
                )
            } else {
                format!(
                    "Can't {action}: {} would go above {}, the mask of {}, and start being masked. Keep it below the mask, or move it with mask:true to mask it.",
                    label(layer),
                    label(group_mask),
                    label(group)
                )
            };
            return Err(OpsError::Operation(msg));
        }
    }
    Ok(())
}

fn check_mask_pairs(
    before: &[Layer],
    after: &[Layer],
    action: &str,
    moved_ids: &HashSet<String>,
    mask_asked: bool,
) -> Result<(), OpsError> {
    check_group_masks(
        &group_masks(before),
        &group_masks(after),
        before,
        action,
        None,
    )?;
    check_mask_group_sides_move(before, after, moved_ids, action, mask_asked)?;
    let mut was = mask_targets(before);
    let now = mask_targets(after);
    let by_id: HashMap<&str, &Layer> = before.iter().map(|l| (l.id.as_str(), l)).collect();

    for (mask_id, masked_opt) in &now {
        let Some(masked_id) = masked_opt.as_deref() else {
            continue;
        };
        if was.get(mask_id).and_then(|o| o.as_deref()).is_some() || !moved_ids.contains(masked_id) {
            continue;
        }
        if mask_asked {
            was.insert(mask_id.clone(), Some(masked_id.to_string()));
            continue;
        }
        let m_label = by_id
            .get(mask_id.as_str())
            .map(|l| label(l))
            .unwrap_or_else(|| label_id(mask_id));
        let t_label = by_id
            .get(masked_id)
            .map(|l| label(l))
            .unwrap_or_else(|| label_id(masked_id));
        return Err(OpsError::Operation(format!(
            "Can't {action}: the mask {m_label} would start masking {t_label}. To mask it on purpose, send the same move with mask: true; otherwise drop it somewhere else."
        )));
    }
    for (mask_id, masked_opt) in &now {
        if masked_opt.is_some() || was.contains_key(mask_id) {
            continue;
        }
        let m_label = by_id
            .get(mask_id.as_str())
            .map(|l| label(l))
            .unwrap_or_else(|| label_id(mask_id));
        return Err(OpsError::Operation(format!(
            "Can't {action}: the mask {m_label} would have no visible layer above it to mask. Move the mask and the layer it masks together."
        )));
    }
    check_masks(
        &was,
        &now,
        before,
        action,
        "Move the mask and the layer it masks together.",
    )
}

/// Destination for `move_layers` (`engine/layerOrder.js`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum MoveTarget {
    Above { reference_id: String },
    Below { reference_id: String },
    Top { parent_id: Option<String> },
    Bottom { parent_id: Option<String> },
}

/// Result of `move_layers`.
#[derive(Debug, Clone)]
pub struct MoveLayersResult {
    pub layers: Vec<Layer>,
    pub moved_ids: Vec<String>,
}

/// Move layers to a new stacking position or parent group, preserving canvas appearance.
pub fn move_layers(
    document: &Document,
    scene_id: &str,
    layer_ids: &[String],
    target: &MoveTarget,
    fonts: Option<&FontRegistry>,
    mask: bool,
) -> Result<Option<MoveLayersResult>, OpsError> {
    let action = "move layers";
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;
    let layers = &scene.layers;
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    if layer_ids.is_empty() {
        return Err(OpsError::Operation(format!(
            "Can't {action}: choose at least one layer."
        )));
    }
    for id in layer_ids {
        if !by_id.contains_key(id.as_str()) {
            return Err(missing_layer_error(document, scene, id, action));
        }
    }

    let (parent, reference): (Option<&Layer>, Option<&Layer>) = match target {
        MoveTarget::Above { reference_id } | MoveTarget::Below { reference_id } => {
            let Some(ref_layer) = by_id.get(reference_id.as_str()).copied() else {
                return Err(missing_layer_error(document, scene, reference_id, action));
            };
            let p = parent_key(ref_layer, &by_id).and_then(|pid| by_id.get(pid).copied());
            (p, Some(ref_layer))
        }
        MoveTarget::Top { parent_id } | MoveTarget::Bottom { parent_id } => match parent_id {
            Some(pid) => {
                let Some(p) = by_id.get(pid.as_str()).copied() else {
                    return Err(missing_layer_error(document, scene, pid, action));
                };
                (Some(p), None)
            }
            None => (None, None),
        },
    };

    if let Some(p) = parent {
        if p.layer_type == LayerType::Component {
            return Err(OpsError::Operation(format!(
                "Can't {action}: {} is a component instance, whose layers come from its main component. Edit the main component instead.",
                label(p)
            )));
        }
        if p.layer_type != LayerType::Group {
            return Err(OpsError::Operation(format!(
                "Can't {action}: {} is not a group, and only groups hold layers.",
                label(p)
            )));
        }
    }

    let roots = roots_of(layers, layer_ids, &by_id);
    let moving: HashSet<String> = roots.iter().map(|r| r.id.clone()).collect();
    if let Some(p) = parent {
        let mut around = vec![p];
        around.extend(ancestors_of(p, &by_id));
        if let Some(inside) = roots
            .iter()
            .copied()
            .find(|r| around.iter().any(|a| a.id == r.id))
        {
            let msg = if inside.id == p.id {
                format!("Can't {action}: {} can't go into itself.", label(inside))
            } else {
                format!(
                    "Can't {action}: {} can't go into {}, which is inside it.",
                    label(inside),
                    label(p)
                )
            };
            return Err(OpsError::Operation(msg));
        }
    }

    let parent_id = parent.map(|p| p.id.clone());
    let mut new_chain: Vec<&Layer> = Vec::new();
    if let Some(p) = parent {
        new_chain.push(p);
        new_chain.extend(ancestors_of(p, &by_id));
    }
    for root in &roots {
        if parent_key(root, &by_id) == parent_id.as_deref() {
            continue;
        }
        let old_chain = ancestors_of(root, &by_id);
        let shared = old_chain
            .iter()
            .find(|o| new_chain.iter().any(|n| n.id == o.id))
            .map(|l| l.id.as_str());
        let leaving: &[&Layer] = match shared {
            Some(sid) => &old_chain[..old_chain.iter().position(|x| x.id == sid).unwrap()],
            None => &old_chain[..],
        };
        let entering: &[&Layer] = match shared {
            Some(sid) => &new_chain[..new_chain.iter().position(|x| x.id == sid).unwrap()],
            None => &new_chain[..],
        };
        for (groups, verb) in [(leaving, "leave"), (entering, "move into")] {
            if let Some(anim_grp) = groups.iter().copied().find(|g| moves_its_layers(g)) {
                return Err(OpsError::Operation(format!(
                    "Can't {action}: {} would {verb} {}, which is animated, so it would not stay in place while {} moves. Move it within its own group, or remove the group's animation first.",
                    label(root),
                    label(anim_grp),
                    label(anim_grp)
                )));
            }
        }
    }

    let from_new_parent = parent
        .map(|p| world_matrix_of(p, layers))
        .unwrap_or(Affine2D::IDENTITY)
        .inverse()
        .ok_or_else(|| {
            OpsError::Operation(format!(
                "Can't {action}: {} is scaled to zero.",
                label(parent.unwrap())
            ))
        })?;

    let mut moved_layers = Vec::with_capacity(roots.len());
    for root in &roots {
        if parent_key(root, &by_id) == parent_id.as_deref() {
            moved_layers.push((*root).clone());
        } else {
            let mat = from_new_parent.multiply(parent_matrix_of(root, layers));
            let mut m = move_layer_space(root, mat, &document.scenes, fonts)
                .map_err(|e| OpsError::Operation(format!("Can't {action}: {e}")))?;
            m.parent_id = parent_id.clone();
            moved_layers.push(m);
        }
    }

    let siblings: Vec<&Layer> = layers
        .iter()
        .filter(|l| !moving.contains(&l.id) && parent_key(l, &by_id) == parent_id.as_deref())
        .collect();

    let (anchor_id, insert_before): (Option<&str>, bool) = match target {
        MoveTarget::Above { .. } => (reference.map(|r| r.id.as_str()), false),
        MoveTarget::Below { .. } => (reference.map(|r| r.id.as_str()), true),
        MoveTarget::Top { .. } => (
            siblings
                .last()
                .map(|l| l.id.as_str())
                .or(parent.map(|p| p.id.as_str())),
            false,
        ),
        MoveTarget::Bottom { .. } => {
            if let Some(first) = siblings.first() {
                (Some(first.id.as_str()), true)
            } else {
                (parent.map(|p| p.id.as_str()), false)
            }
        }
    };

    let mut next = Vec::with_capacity(layers.len());
    if anchor_id.is_none() && matches!(target, MoveTarget::Bottom { .. }) {
        next.extend(moved_layers.iter().cloned());
    }
    for layer in layers {
        if anchor_id == Some(layer.id.as_str()) {
            if moving.contains(&layer.id) {
                next.extend(moved_layers.iter().cloned());
            } else if insert_before {
                next.extend(moved_layers.iter().cloned());
                next.push(layer.clone());
            } else {
                next.push(layer.clone());
                next.extend(moved_layers.iter().cloned());
            }
        } else if !moving.contains(&layer.id) {
            next.push(layer.clone());
        }
    }
    if anchor_id.is_none() && matches!(target, MoveTarget::Top { .. }) {
        next.extend(moved_layers.iter().cloned());
    }

    if same_order(layers, &next) {
        return Ok(None);
    }
    check_mask_pairs(layers, &next, action, &moving, mask)?;
    Ok(Some(MoveLayersResult {
        layers: next,
        moved_ids: roots.iter().map(|r| r.id.clone()).collect(),
    }))
}

/// Destination for `reorder_layers` (`engine/layerOrder.js`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ReorderTarget {
    Front,
    Back,
    Forward,
    Backward,
    Index(usize),
}

fn move_within(order: &[Layer], chosen: &HashSet<String>, to: &ReorderTarget) -> Vec<Layer> {
    match to {
        ReorderTarget::Front => {
            let mut out: Vec<Layer> = order
                .iter()
                .filter(|l| !chosen.contains(&l.id))
                .cloned()
                .collect();
            out.extend(order.iter().filter(|l| chosen.contains(&l.id)).cloned());
            out
        }
        ReorderTarget::Back => {
            let mut out: Vec<Layer> = order
                .iter()
                .filter(|l| chosen.contains(&l.id))
                .cloned()
                .collect();
            out.extend(order.iter().filter(|l| !chosen.contains(&l.id)).cloned());
            out
        }
        ReorderTarget::Forward => {
            let mut result = order.to_vec();
            if result.len() >= 2 {
                for at in (0..=result.len() - 2).rev() {
                    if chosen.contains(&result[at].id) && !chosen.contains(&result[at + 1].id) {
                        result.swap(at, at + 1);
                    }
                }
            }
            result
        }
        ReorderTarget::Backward => {
            let mut result = order.to_vec();
            for at in 1..result.len() {
                if chosen.contains(&result[at].id) && !chosen.contains(&result[at - 1].id) {
                    result.swap(at, at - 1);
                }
            }
            result
        }
        ReorderTarget::Index(_) => order.to_vec(),
    }
}

/// Reorder layers among their own group siblings (`engine/layerOrder.js reorderLayers`).
pub fn reorder_layers(
    layers: &[Layer],
    layer_ids: &[String],
    to: &ReorderTarget,
) -> Result<Option<Vec<Layer>>, OpsError> {
    let action = "reorder layers";
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    if layer_ids.is_empty() {
        return Err(OpsError::Operation(format!(
            "Can't {action}: choose at least one layer."
        )));
    }
    for id in layer_ids {
        if !by_id.contains_key(id.as_str()) {
            return Err(OpsError::Operation(format!("Layer {id} was not found.")));
        }
    }
    let roots = roots_of(layers, layer_ids, &by_id);
    if matches!(to, ReorderTarget::Index(_)) && roots.len() != 1 {
        return Err(OpsError::Operation(format!(
            "Can't {action}: a place number moves one layer at a time."
        )));
    }
    let chosen: HashSet<String> = roots.iter().map(|r| r.id.clone()).collect();
    let mut next = layers.to_vec();

    let mut group_keys: Vec<Option<String>> = Vec::new();
    for root in &roots {
        let gk = parent_key(root, &by_id).map(String::from);
        if !group_keys.contains(&gk) {
            group_keys.push(gk);
        }
    }

    for group_id in group_keys {
        let slots: Vec<usize> = layers
            .iter()
            .enumerate()
            .filter(|(_, l)| parent_key(l, &by_id) == group_id.as_deref())
            .map(|(i, _)| i)
            .collect();
        let order: Vec<Layer> = slots.iter().map(|&i| layers[i].clone()).collect();
        let result = match to {
            ReorderTarget::Index(idx) => {
                if *idx >= order.len() {
                    return Err(OpsError::Operation(format!(
                        "Can't {action}: the place must be a whole number from 0 (bottom) to {} (top) for {}.",
                        order.len().saturating_sub(1),
                        label(roots[0])
                    )));
                }
                let mut filtered: Vec<Layer> = order
                    .into_iter()
                    .filter(|l| !chosen.contains(&l.id))
                    .collect();
                filtered.insert(*idx, roots[0].clone());
                filtered
            }
            _ => {
                let grp = group_id.as_deref().and_then(|gid| by_id.get(gid).copied());
                let mask = mask_of_group(grp, layers);
                let split = mask
                    .filter(|m| !chosen.contains(&m.id))
                    .and_then(|m| order.iter().position(|l| l.id == m.id));
                if let Some(s) = split {
                    let mut out = move_within(&order[..s], &chosen, to);
                    out.push(order[s].clone());
                    out.extend(move_within(&order[s + 1..], &chosen, to));
                    out
                } else {
                    move_within(&order, &chosen, to)
                }
            }
        };
        for (slot, layer) in slots.into_iter().zip(result) {
            next[slot] = layer;
        }
    }

    if same_order(layers, &next) {
        return Ok(None);
    }
    check_mask_pairs(layers, &next, action, &chosen, false)?;
    Ok(Some(next))
}

/// Set `visible` and/or `locked` flags on layers (`engine/layerOrder.js setLayerFlags`).
pub fn set_layer_flags(
    layers: &[Layer],
    layer_ids: &[String],
    visible: Option<bool>,
    locked: Option<bool>,
) -> Result<Option<Vec<Layer>>, OpsError> {
    if visible.is_none() && locked.is_none() {
        return Err(OpsError::Operation(
            "Choose visible, locked, or both.".to_string(),
        ));
    }
    let verb = match (visible, locked) {
        (Some(true), _) => "show",
        (Some(false), _) => "hide",
        (None, Some(true)) => "lock",
        (None, Some(false)) => "unlock",
        (None, None) => unreachable!(),
    };
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    if layer_ids.is_empty() {
        return Err(OpsError::Operation(format!(
            "Can't {verb} layers: choose at least one layer."
        )));
    }
    for id in layer_ids {
        if !by_id.contains_key(id.as_str()) {
            return Err(OpsError::Operation(format!("Layer {id} was not found.")));
        }
    }

    let chosen: HashSet<&str> = layer_ids.iter().map(String::as_str).collect();
    let mut changed = false;
    let next: Vec<Layer> = layers
        .iter()
        .map(|layer| {
            if !chosen.contains(layer.id.as_str()) {
                return layer.clone();
            }
            let vis_same = visible.is_none_or(|v| layer.visible == v);
            let lock_same = locked.is_none_or(|l| layer.locked == l);
            if vis_same && lock_same {
                return layer.clone();
            }
            changed = true;
            let mut copy = layer.clone();
            if let Some(v) = visible {
                copy.visible = v;
            }
            if let Some(l) = locked {
                copy.locked = l;
            }
            copy
        })
        .collect();

    if !changed {
        return Ok(None);
    }

    if visible.is_some() {
        let before = mask_targets(layers);
        for (mask_id, masked_opt) in mask_targets(&next) {
            if masked_opt.is_some() || before.get(&mask_id).is_some_and(Option::is_none) {
                continue;
            }
            let mask_name = by_id
                .get(mask_id.as_str())
                .map(|l| label(l))
                .unwrap_or_else(|| label_id(&mask_id));
            let hint = if chosen.contains(mask_id.as_str()) {
                "Show the layer above it first."
            } else {
                "Hide the mask too."
            };
            return Err(OpsError::Operation(format!(
                "Can't {verb} layers: the mask {mask_name} would have no visible layer above it to mask. {hint}"
            )));
        }
    }

    Ok(Some(next))
}
