//! Translates tool-neutral quality checker fixes (`FixSpec`) into concrete `kino_ops` JSON
//! operation lists (`backend/agent/quality-fixes.mjs`) and guards `split_image` layouts (`index.js keepLayouts`).

use std::collections::{BTreeMap, HashSet};

use kino_anim::{evaluate_layer, shift_animation, EvalContext};
use kino_geom::move_layer_by_world_delta;
use kino_schema::{Animation, Document, Layer, Scene};
use serde_json::{json, Map, Value};

use crate::check_view::{CheckView, ViewItem};
use crate::techniques::judder_blur_id;
use crate::types::{AutoFixSuggestion, Finding, FixSpec};

#[inline]
fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// True when `item` belongs to a `split_image` layout group (`<group>-px` child), so placement
/// fixes should not auto-move it (`engine/quality/index.js laidOut`).
pub fn is_laid_out_piece(view: &CheckView, item: &ViewItem) -> bool {
    let is_piece = |entry: &ViewItem| {
        entry.kind == "group"
            && view
                .items
                .iter()
                .any(|c| c.parent_id.as_deref() == Some(entry.id.as_str()) && c.id == format!("{}-px", entry.id))
    };
    view.chain_of(item).into_iter().any(|link| {
        is_piece(link)
            || link.parent_id.as_deref().is_some_and(|pid| {
                view.items
                    .iter()
                    .any(|sib| sib.parent_id.as_deref() == Some(pid) && is_piece(sib))
            })
    })
}

fn placing_item_ids(fix: &FixSpec) -> Vec<&str> {
    match fix {
        FixSpec::Move { item_id, .. } | FixSpec::Transform { item_id, .. } => vec![item_id.as_str()],
        FixSpec::Group { changes, .. } => changes.iter().flat_map(placing_item_ids).collect(),
        _ => Vec::new(),
    }
}

/// Guards `split_image` layouts by disabling `auto` on placement fixes that touch them.
pub fn keep_layouts(view: &CheckView, findings: &mut [Finding]) {
    for finding in findings.iter_mut() {
        let Some(fix) = &mut finding.fix else {
            continue;
        };
        if !fix.is_auto() {
            continue;
        }
        let held_name = placing_item_ids(fix)
            .into_iter()
            .filter_map(|id| view.item_by_id(id))
            .find(|item| is_laid_out_piece(view, item))
            .map(|item| item.name.clone());
        if let Some(name) = held_name {
            fix.set_auto(false);
            finding.message.push_str(&format!(
                " Its fix is not applied: {name} is part of a split_image layout placed on purpose; move it by hand if it should move."
            ));
        }
    }
}

fn free_unique_id(taken: &HashSet<String>, base: &str) -> String {
    if !taken.contains(base) {
        return base.to_string();
    }
    let mut n = 2usize;
    loop {
        let cand = format!("{base}-{n}");
        if !taken.contains(&cand) {
            return cand;
        }
        n += 1;
    }
}

fn free_layer_id(scene: &Scene, base: &str) -> String {
    let taken: HashSet<String> = scene.layers.iter().map(|l| l.id.clone()).collect();
    free_unique_id(&taken, base)
}

fn free_anim_id(scene: &Scene, base: &str) -> String {
    let taken: HashSet<String> = scene
        .layers
        .iter()
        .flat_map(|l| l.animations.iter().map(|a| a.id().to_string()))
        .collect();
    free_unique_id(&taken, base)
}

fn find_editable_layer<'a>(
    item_id: &str,
    view: &CheckView,
    doc: &'a Document,
) -> Option<(&'a Scene, &'a Layer)> {
    let item = view.item_by_id(item_id)?;
    if item.source.scene_background
        || item.source.component_background
        || item.source.component_path.is_some()
    {
        return None;
    }
    let scene = doc.scenes.iter().find(|s| s.id == item.source.scene_id)?;
    let layer = scene.layers.iter().find(|l| l.id == item.source.layer_id)?;
    Some((scene, layer))
}

fn shifted_animation_updates(
    animations: &[Animation],
    dx: f64,
    dy: f64,
    scale: f64,
    scene_id: Option<&str>,
) -> Vec<Value> {
    let mut ops = Vec::new();
    for anim in animations {
        let moved = if dx != 0.0 || dy != 0.0 {
            shift_animation(anim, dx, dy)
        } else {
            anim.clone()
        };
        match (&moved, anim) {
            (
                Animation::In(m) | Animation::Out(m) | Animation::Custom(m),
                Animation::In(o) | Animation::Out(o) | Animation::Custom(o),
            ) => {
                let mut props = Map::new();
                let scale_map = |vals: &BTreeMap<String, Value>| -> BTreeMap<String, Value> {
                    if (scale - 1.0).abs() < 1e-9 {
                        return vals.clone();
                    }
                    let mut out = vals.clone();
                    for k in ["scaleX", "scaleY"] {
                        if let Some(v) = out.get(k).and_then(Value::as_f64) {
                            out.insert(k.to_string(), json!((v * scale * 1e4).round() / 1e4));
                        }
                    }
                    out
                };
                let next_from = scale_map(&m.from);
                let next_to = scale_map(&m.to);
                if next_from != o.from {
                    props.insert("from".to_string(), json!(next_from));
                }
                if next_to != o.to {
                    props.insert("to".to_string(), json!(next_to));
                }
                if m.motion_path != o.motion_path {
                    props.insert("motionPath".to_string(), json!(m.motion_path));
                }
                if !props.is_empty() {
                    let mut op = json!({
                        "op": "update_animation",
                        "animationId": anim.id(),
                        "properties": props,
                    });
                    if let Some(sid) = scene_id {
                        op["sceneId"] = json!(sid);
                    }
                    ops.push(op);
                }
            }
            (Animation::Composed(mc), _) => {
                ops.extend(shifted_animation_updates(
                    &mc.animations,
                    dx,
                    dy,
                    scale,
                    scene_id,
                ));
            }
            _ => {}
        }
    }
    ops
}

fn world_delta_to_local(layer: &Layer, scene: &Scene, dx: f64, dy: f64) -> (f64, f64) {
    let nodes: Vec<kino_geom::HierarchyNode<'_>> = scene
        .layers
        .iter()
        .map(|l| kino_geom::HierarchyNode {
            id: l.id.as_str(),
            parent_id: l.parent_id.as_deref(),
            transform: kino_geom::LayerTransform {
                x: l.x,
                y: l.y,
                width: l.width,
                height: l.height,
                rotation: l.rotation,
                scale_x: l.scale_x,
                scale_y: l.scale_y,
                skew_x: l.skew_x,
                skew_y: l.skew_y.unwrap_or(0.0),
                anchor: l.anchor,
            },
        })
        .collect();
    if nodes.iter().any(|n| n.id == layer.id) {
        let p = move_layer_by_world_delta(&layer.id, &nodes, dx, dy);
        (p.x, p.y)
    } else {
        (layer.x + dx, layer.y + dy)
    }
}

/// Translates a `FixSpec` on `finding` into concrete `kino_ops` JSON operations.
pub fn fix_ops_for(
    fix: &FixSpec,
    finding: &Finding,
    view: &CheckView,
    doc: &Document,
) -> AutoFixSuggestion {
    let (ops, auto, hint) = translate_fix(fix, view, doc);
    AutoFixSuggestion {
        rule: finding.rule.clone(),
        item_id: finding.item_id.clone(),
        auto,
        ops,
        hint,
    }
}

fn translate_fix(
    fix: &FixSpec,
    view: &CheckView,
    doc: &Document,
) -> (Vec<Value>, bool, Option<String>) {
    let scene_field = |sid: &str| -> Option<String> {
        if sid != view.scene_id {
            Some(sid.to_string())
        } else {
            None
        }
    };

    match fix {
        FixSpec::Hint { text, .. } => (Vec::new(), false, Some(text.clone())),

        FixSpec::Group { changes, auto, .. } => {
            let mut all_ops = Vec::new();
            let mut all_auto = *auto;
            for ch in changes {
                let mut child = ch.clone();
                if *auto {
                    child.set_auto(true);
                }
                let (ops, ok, hint) = translate_fix(&child, view, doc);
                if ops.is_empty() {
                    return (Vec::new(), false, hint);
                }
                all_ops.extend(ops);
                all_auto = all_auto && ok;
            }
            (all_ops, all_auto, None)
        }

        FixSpec::Move {
            item_id,
            dx,
            dy,
            auto,
            ..
        } => {
            let Some((scene, layer)) = find_editable_layer(item_id, view, doc) else {
                return (
                    Vec::new(),
                    false,
                    Some("Move this layer in its component scene.".to_string()),
                );
            };
            let (nx, ny) = world_delta_to_local(layer, scene, *dx, *dy);
            let (rx, ry) = (nx.round(), ny.round());
            let mut op = json!({
                "op": "update_layer",
                "layerId": layer.id,
                "properties": { "x": rx, "y": ry }
            });
            let sf = scene_field(&scene.id);
            if let Some(ref sid) = sf {
                op["sceneId"] = json!(sid);
            }
            let mut ops = vec![op];
            ops.extend(shifted_animation_updates(
                &layer.animations,
                rx - layer.x,
                ry - layer.y,
                1.0,
                sf.as_deref(),
            ));
            (ops, *auto, None)
        }

        FixSpec::Transform {
            item_id,
            scale,
            dx,
            dy,
            auto,
            ..
        } => {
            let Some((scene, layer)) = find_editable_layer(item_id, view, doc) else {
                return (
                    Vec::new(),
                    false,
                    Some("Transform this layer in its component scene.".to_string()),
                );
            };
            let (nx, ny) = world_delta_to_local(layer, scene, *dx, *dy);
            let (rx, ry) = (nx.round(), ny.round());
            let sx = round3(layer.scale_x * scale);
            let sy = round3(layer.scale_y * scale);
            let mut op = json!({
                "op": "update_layer",
                "layerId": layer.id,
                "properties": { "x": rx, "y": ry, "scaleX": sx, "scaleY": sy }
            });
            let sf = scene_field(&scene.id);
            if let Some(ref sid) = sf {
                op["sceneId"] = json!(sid);
            }
            let mut ops = vec![op];
            ops.extend(shifted_animation_updates(
                &layer.animations,
                rx - layer.x,
                ry - layer.y,
                *scale,
                sf.as_deref(),
            ));
            (ops, *auto, None)
        }

        FixSpec::Item {
            item_id,
            properties,
            auto,
            ..
        } => {
            let Some((scene, layer)) = find_editable_layer(item_id, view, doc) else {
                return (
                    Vec::new(),
                    false,
                    Some("Edit this layer inside its component scene.".to_string()),
                );
            };
            let mut op = json!({
                "op": "update_layer",
                "layerId": layer.id,
                "properties": properties
            });
            if let Some(sid) = scene_field(&scene.id) {
                op["sceneId"] = json!(sid);
            }
            (vec![op], *auto, None)
        }

        FixSpec::Layer {
            layer_id,
            properties,
            auto,
            ..
        } => (
            vec![json!({
                "op": "update_layer",
                "layerId": layer_id,
                "properties": properties
            })],
            *auto,
            None,
        ),

        FixSpec::Scene { properties, auto } => (
            vec![json!({
                "op": "update_scene",
                "sceneId": view.scene_id,
                "properties": properties
            })],
            *auto,
            None,
        ),

        FixSpec::Tween {
            tween_id,
            item_id,
            properties,
            auto,
            ..
        } => {
            let Some(tw) = view.tweens.iter().find(|t| t.id == *tween_id) else {
                return (
                    Vec::new(),
                    false,
                    Some("Update the animation timing as described.".to_string()),
                );
            };
            let Some(anim_id) = &tw.source.animation_id else {
                return (
                    Vec::new(),
                    false,
                    Some("Update this animation in its component scene.".to_string()),
                );
            };
            let from_copy = view
                .item_by_id(item_id)
                .is_some_and(|i| i.source.component_path.is_some());
            let mut op = json!({
                "op": "update_animation",
                "animationId": anim_id,
                "properties": properties
            });
            if let Some(sid) = scene_field(&tw.source.scene_id) {
                op["sceneId"] = json!(sid);
            }
            (vec![op], *auto && !from_copy, None)
        }

        FixSpec::Tweens { changes, auto } => {
            let mut ops = Vec::new();
            let mut from_copy = false;
            for ch in changes {
                let Some(tw) = view.tweens.iter().find(|t| t.id == ch.tween_id) else {
                    return (
                        Vec::new(),
                        false,
                        Some("Update the animation timing as described.".to_string()),
                    );
                };
                let Some(anim_id) = &tw.source.animation_id else {
                    return (
                        Vec::new(),
                        false,
                        Some("Update these animations in their component scene.".to_string()),
                    );
                };
                if view
                    .item_by_id(&ch.item_id)
                    .is_some_and(|i| i.source.component_path.is_some())
                {
                    from_copy = true;
                }
                let mut op = json!({
                    "op": "update_animation",
                    "animationId": anim_id,
                    "properties": ch.properties
                });
                if let Some(sid) = scene_field(&tw.source.scene_id) {
                    op["sceneId"] = json!(sid);
                }
                ops.push(op);
            }
            (ops, *auto && !from_copy, None)
        }

        FixSpec::Animation {
            animation_id,
            item_id,
            properties,
            auto,
            ..
        } => {
            let Some((scene, _)) = find_editable_layer(item_id, view, doc) else {
                return (
                    Vec::new(),
                    false,
                    Some("Update the animation in its component scene.".to_string()),
                );
            };
            let mut op = json!({
                "op": "update_animation",
                "animationId": animation_id,
                "properties": properties
            });
            if let Some(sid) = scene_field(&scene.id) {
                op["sceneId"] = json!(sid);
            }
            (vec![op], *auto, None)
        }

        FixSpec::Fades { changes, auto } => {
            let mut ops = Vec::new();
            for ch in changes {
                let Some((scene, layer)) = find_editable_layer(&ch.item_id, view, doc) else {
                    return (
                        Vec::new(),
                        false,
                        Some("Add a fade animation in the component scene.".to_string()),
                    );
                };
                let mut fade = json!({
                    "op": "add_animation",
                    "layerId": layer.id,
                    "id": free_anim_id(scene, &format!("{}.fade-{}", layer.id, ch.mode)),
                    "preset": "preset-fade",
                    "mode": ch.mode,
                    "start": round3(ch.start),
                    "duration": round3((ch.end - ch.start).max(0.05))
                });
                if let Some(sid) = scene_field(&scene.id) {
                    fade["sceneId"] = json!(sid);
                }
                ops.push(fade);
            }
            (ops, *auto, None)
        }

        FixSpec::Font {
            item_ids,
            family,
            weight,
            style,
            auto,
            ..
        } => {
            let mut layer_ids = Vec::new();
            for id in item_ids {
                if let Some((_, layer)) = find_editable_layer(id, view, doc) {
                    layer_ids.push(layer.id.clone());
                }
            }
            if layer_ids.is_empty() {
                return (
                    Vec::new(),
                    false,
                    Some(format!("Set font family to {family}.")),
                );
            }
            let mut props = Map::new();
            props.insert("fontFamily".to_string(), json!(family));
            if let Some(w) = weight {
                props.insert("fontWeight".to_string(), json!(w));
            }
            if let Some(st) = style {
                props.insert("fontStyle".to_string(), json!(st));
            }
            let ops = layer_ids
                .into_iter()
                .map(|lid| {
                    json!({
                        "op": "update_layer",
                        "layerId": lid,
                        "properties": props
                    })
                })
                .collect();
            (ops, *auto, None)
        }

        FixSpec::Reorder {
            item_id,
            above_id,
            auto,
        } => {
            let Some((scene, layer)) = find_editable_layer(item_id, view, doc) else {
                return (
                    Vec::new(),
                    false,
                    Some(format!("Move {item_id} above {above_id}.")),
                );
            };
            let Some((_, above_layer)) = find_editable_layer(above_id, view, doc) else {
                return (
                    Vec::new(),
                    false,
                    Some(format!("Move {item_id} above {above_id}.")),
                );
            };
            let mut op = json!({
                "op": "move_layers",
                "layerIds": [layer.id],
                "position": "above",
                "referenceId": above_layer.id
            });
            if let Some(sid) = scene_field(&scene.id) {
                op["sceneId"] = json!(sid);
            }
            (vec![op], *auto, None)
        }

        FixSpec::DeleteItem { item_id, auto } => {
            let Some((scene, layer)) = find_editable_layer(item_id, view, doc) else {
                return (
                    Vec::new(),
                    false,
                    Some(format!("Delete layer {item_id}.")),
                );
            };
            let mut op = json!({
                "op": "delete_layer",
                "layerId": layer.id
            });
            if let Some(sid) = scene_field(&scene.id) {
                op["sceneId"] = json!(sid);
            }
            (vec![op], *auto, None)
        }

        FixSpec::Plate {
            item_id,
            box_rect,
            fill,
            opacity,
            radius,
            auto,
        } => {
            let Some((scene, layer)) = find_editable_layer(item_id, view, doc) else {
                return (
                    Vec::new(),
                    false,
                    Some("Put a solid plate behind the text.".to_string()),
                );
            };
            if layer.parent_id.is_some() {
                return (
                    Vec::new(),
                    false,
                    Some("Put a solid plate under the text (add_layer a rectangle, then move_layers below it).".to_string()),
                );
            }
            let name = free_layer_id(scene, &format!("{}-plate", layer.id));
            let add_op = json!({
                "op": "add_layer",
                "layerType": "rectangle",
                "properties": {
                    "name": name,
                    "role": "decor",
                    "x": box_rect.x0,
                    "y": box_rect.y0,
                    "width": box_rect.width(),
                    "height": box_rect.height(),
                    "fill": fill,
                    "opacity": opacity,
                    "radius": radius
                }
            });
            let move_op = json!({
                "op": "move_layers",
                "layerIds": [name],
                "position": "below",
                "referenceId": layer.id
            });
            (vec![add_op, move_op], *auto, None)
        }

        FixSpec::Motion {
            technique,
            item_id,
            start,
            duration,
            easing,
            scale,
            dx,
            dy,
            spacing,
            auto,
            ..
        } => {
            let Some((scene, layer)) = find_editable_layer(item_id, view, doc) else {
                return (
                    Vec::new(),
                    false,
                    Some("Add a slow hold motion on this layer.".to_string()),
                );
            };
            let state = evaluate_layer(layer, *start, &EvalContext::layer_default())
                .unwrap_or_else(|_| layer.clone());
            let mut from = Map::new();
            let mut to = Map::new();
            let anim_name = match technique.as_str() {
                "slow-push" => {
                    let s = scale.unwrap_or(1.04);
                    let sx = round3(state.scale_x);
                    let sy = round3(state.scale_y);
                    from.insert("scaleX".to_string(), json!(sx));
                    from.insert("scaleY".to_string(), json!(sy));
                    to.insert("scaleX".to_string(), json!(round3(sx * s)));
                    to.insert("scaleY".to_string(), json!(round3(sy * s)));
                    if dx.unwrap_or(0.0) != 0.0 || dy.unwrap_or(0.0) != 0.0 {
                        from.insert("x".to_string(), json!(round3(state.x)));
                        from.insert("y".to_string(), json!(round3(state.y)));
                        to.insert("x".to_string(), json!(round3(state.x + dx.unwrap_or(0.0))));
                        to.insert("y".to_string(), json!(round3(state.y + dy.unwrap_or(0.0))));
                    }
                    "Slow push"
                }
                "type-kinetic" => {
                    let ls = round3(state.letter_spacing);
                    from.insert("letterSpacing".to_string(), json!(ls));
                    to.insert(
                        "letterSpacing".to_string(),
                        json!(round3(ls + spacing.unwrap_or(4.0))),
                    );
                    "Letters spread"
                }
                _ => {
                    if let Some(d) = dx.filter(|&v| v != 0.0) {
                        from.insert("x".to_string(), json!(round3(state.x)));
                        to.insert("x".to_string(), json!(round3(state.x + d)));
                    }
                    if let Some(d) = dy.filter(|&v| v != 0.0) {
                        from.insert("y".to_string(), json!(round3(state.y)));
                        to.insert("y".to_string(), json!(round3(state.y + d)));
                    }
                    "Drift"
                }
            };
            let op = json!({
                "op": "add_animation",
                "layerId": layer.id,
                "animation": {
                    "id": free_anim_id(scene, &format!("{}.hold", layer.id)),
                    "kind": "custom",
                    "name": anim_name,
                    "start": start,
                    "duration": duration,
                    "easing": easing,
                    "from": from,
                    "to": to
                }
            });
            (vec![op], *auto, None)
        }

        FixSpec::Smear {
            item_id,
            animations,
            auto,
        } => {
            let Some((scene, layer)) = find_editable_layer(item_id, view, doc) else {
                return (
                    Vec::new(),
                    false,
                    Some("Add directional-blur motion blur keys.".to_string()),
                );
            };
            let first_start = animations
                .first()
                .and_then(|v| v.get("start"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let base = judder_blur_id(&layer.id, first_start);
            let ops = animations
                .iter()
                .enumerate()
                .map(|(idx, anim)| {
                    let mut obj = anim.as_object().cloned().unwrap_or_default();
                    obj.insert(
                        "id".to_string(),
                        json!(free_anim_id(scene, &format!("{base}.{}", idx + 1))),
                    );
                    obj.insert("kind".to_string(), json!("effect"));
                    obj.insert("effect".to_string(), json!("directional-blur"));
                    obj.insert("name".to_string(), json!("Motion blur"));
                    json!({
                        "op": "add_animation",
                        "layerId": layer.id,
                        "animation": obj
                    })
                })
                .collect();
            (ops, *auto, None)
        }

        FixSpec::Retime {
            item_id,
            start,
            end,
            auto,
            ..
        } => {
            let Some((scene, layer)) = find_editable_layer(item_id, view, doc) else {
                return (
                    Vec::new(),
                    false,
                    Some("Retime the layer's entrance or exit.".to_string()),
                );
            };
            let mut ops = Vec::new();
            if let Some(end_t) = end {
                for anim in &layer.animations {
                    match anim {
                        Animation::Out(t) if t.start + t.duration > *end_t => {
                            ops.push(json!({
                                "op": "update_animation",
                                "animationId": t.id,
                                "properties": { "start": round3((end_t - t.duration).max(0.0)) }
                            }));
                        }
                        Animation::Hide(h) if h.start > *end_t => {
                            ops.push(json!({
                                "op": "update_animation",
                                "animationId": h.id,
                                "properties": { "start": round3(*end_t) }
                            }));
                        }
                        _ => {}
                    }
                }
                if !layer
                    .animations
                    .iter()
                    .any(|a| matches!(a, Animation::Hide(_)))
                {
                    ops.push(json!({
                        "op": "add_animation",
                        "layerId": layer.id,
                        "animation": {
                            "id": free_anim_id(scene, &format!("{}.leave", layer.id)),
                            "kind": "hide",
                            "name": "Hide",
                            "start": round3(*end_t)
                        }
                    }));
                }
            } else if let Some(start_t) = start {
                let earliest = layer
                    .animations
                    .iter()
                    .filter(|a| matches!(a, Animation::In(_) | Animation::Show(_)))
                    .map(Animation::start)
                    .fold(*start_t, f64::min);
                let delay = start_t - earliest;
                for anim in &layer.animations {
                    if matches!(anim, Animation::In(_) | Animation::Show(_)) && anim.start() < *start_t
                    {
                        ops.push(json!({
                            "op": "update_animation",
                            "animationId": anim.id(),
                            "properties": { "start": round3(anim.start() + delay) }
                        }));
                    }
                }
                if !layer
                    .animations
                    .iter()
                    .any(|a| matches!(a, Animation::In(_) | Animation::Show(_)))
                {
                    ops.push(json!({
                        "op": "add_animation",
                        "layerId": layer.id,
                        "animation": {
                            "id": free_anim_id(scene, &format!("{}.arrive", layer.id)),
                            "kind": "show",
                            "name": "Show",
                            "start": round3(*start_t)
                        }
                    }));
                }
            }
            (ops, *auto, None)
        }

        FixSpec::FrameShot {
            item_id,
            text,
            auto,
        } => {
            let Some((scene, layer)) = find_editable_layer(item_id, view, doc) else {
                return (Vec::new(), false, Some(text.clone()));
            };
            if layer.parent_id.is_some() {
                return (Vec::new(), false, Some(text.clone()));
            }
            let mut op = json!({
                "op": "frame_shot",
                "layerId": layer.id
            });
            if let Some(sid) = scene_field(&scene.id) {
                op["sceneId"] = json!(sid);
            }
            (vec![op], *auto, None)
        }

        FixSpec::MatchReferences { lower, text, auto } => {
            let mut op = json!({ "op": "match_references" });
            if *lower {
                op["lower"] = json!(true);
            }
            (vec![op], *auto, Some(text.clone()))
        }
    }
}
