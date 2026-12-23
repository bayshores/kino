//! Translates tool-neutral quality checker fixes (`FixSpec`) into concrete `kino_ops` JSON
//! operation lists and guards `split_image` layouts.

use std::collections::{BTreeMap, HashSet};

use kino_anim::{EvalContext, evaluate_layer, shift_animation};
use kino_geom::move_layer_by_world_delta;
use kino_schema::{Animation, Document, Layer, LayerType, Scene};
use serde_json::{Map, Value, json};

use crate::check_view::{CheckView, ViewItem};
use crate::techniques::judder_blur_id;
use crate::types::{AutoFixSuggestion, Finding, FixSpec};

#[inline]
fn round3(v: f64) -> f64 {
    (v * 1000.0).round() / 1000.0
}

/// True when `item` belongs to a `split_image` layout group (`<group>-px` child), so placement
/// fixes should not auto-move it.
pub fn is_laid_out_piece(view: &CheckView, item: &ViewItem) -> bool {
    let is_piece = |entry: &ViewItem| {
        entry.kind == LayerType::Group
            && view.items.iter().any(|c| {
                c.parent_id.as_deref() == Some(entry.id.as_str())
                    && c.id == format!("{}-px", entry.id)
            })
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
        FixSpec::Move { item_id, .. } | FixSpec::Transform { item_id, .. } => {
            vec![item_id.as_str()]
        }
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
    layer_id: &str,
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
                        "layerId": layer_id,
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
                    layer_id,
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

type Values = BTreeMap<String, Value>;

/// What a hold motion changes in the starting values of an animation after it:
/// scale times `scale`, x and y plus `offset`, letter spacing plus `spacing`.
#[derive(Default)]
struct HoldChange {
    scale: Option<f64>,
    offset: Option<(f64, f64)>,
    spacing: Option<f64>,
}

impl HoldChange {
    fn apply(&self, values: &Values) -> Values {
        let mut out = values.clone();
        let mut set = |key: &str, at: &dyn Fn(f64) -> f64| {
            if let Some(v) = values.get(key).and_then(Value::as_f64) {
                out.insert(key.to_string(), json!(round3(at(v))));
            }
        };
        if let Some(s) = self.scale {
            set("scaleX", &|v| v * s);
            set("scaleY", &|v| v * s);
        }
        if let Some((dx, dy)) = self.offset {
            set("x", &|v| v + dx);
            set("y", &|v| v + dy);
        }
        if let Some(add) = self.spacing {
            set("letterSpacing", &|v| v + add);
        }
        out
    }
}

/// An animation's start, starting values and keys, for one that has starting values.
fn starting_values(
    animation: &Animation,
) -> Option<(f64, &Values, Option<&Vec<kino_schema::AnimationKey>>)> {
    match animation {
        Animation::In(m) | Animation::Out(m) | Animation::Custom(m) => {
            Some((m.start, &m.from, m.keys.as_ref()))
        }
        Animation::Effect(e) => e.from.as_ref().map(|from| (e.start, from, None)),
        _ => None,
    }
}

/// Whether two value sets are equal (comparing numbers by numeric value).
fn same_values(a: &Values, b: &Values) -> bool {
    a.len() == b.len()
        && a.iter().all(|(key, value)| {
            b.get(key)
                .is_some_and(|other| match (value.as_f64(), other.as_f64()) {
                    (Some(x), Some(y)) => x == y,
                    _ => value == other,
                })
        })
}

/// New starting values as update_animation properties: a keyed animation gets them on its first
/// key, as its `from` is not what plays.
fn keyed_properties(keys: Option<&Vec<kino_schema::AnimationKey>>, from: Values) -> Value {
    let Some(keys) = keys.filter(|keys| !keys.is_empty()) else {
        return json!({ "from": from });
    };
    let keys: Vec<kino_schema::AnimationKey> = keys
        .iter()
        .enumerate()
        .map(|(index, entry)| {
            let mut entry = entry.clone();
            if index == 0 {
                for (key, value) in entry.value.iter_mut() {
                    if let Some(sent) = from.get(key) {
                        *value = sent.clone();
                    }
                }
            }
            entry
        })
        .collect();
    json!({ "keys": keys })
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
                &layer.id,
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
                &layer.id,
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
            let item = view.item_by_id(item_id);
            let from_copy = item.is_some_and(|i| i.source.component_path.is_some());
            let mut op = json!({
                "op": "update_animation",
                "animationId": anim_id,
                "properties": properties
            });
            if let Some(it) = item {
                op["layerId"] = json!(it.source.layer_id);
            }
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
                let item = view.item_by_id(&ch.item_id);
                if item.is_some_and(|i| i.source.component_path.is_some()) {
                    from_copy = true;
                }
                let mut op = json!({
                    "op": "update_animation",
                    "animationId": anim_id,
                    "properties": ch.properties
                });
                if let Some(it) = item {
                    op["layerId"] = json!(it.source.layer_id);
                }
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
            let Some((scene, layer)) = find_editable_layer(item_id, view, doc) else {
                return (
                    Vec::new(),
                    false,
                    Some("Update the animation in its component scene.".to_string()),
                );
            };
            let mut op = json!({
                "op": "update_animation",
                "layerId": layer.id,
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
                // A sound is drawn nowhere, so it has no item in the view: look in the scene.
                let sound = || {
                    let scene = doc.scenes.iter().find(|s| s.id == view.scene.id)?;
                    let layer = scene.layers.iter().find(|l| l.id == ch.item_id)?;
                    (layer.layer_type == LayerType::Audio).then_some((scene, layer))
                };
                let Some((scene, layer)) =
                    find_editable_layer(&ch.item_id, view, doc).or_else(sound)
                else {
                    return (
                        Vec::new(),
                        false,
                        Some("Add a fade animation in the component scene.".to_string()),
                    );
                };
                if layer.layer_type == LayerType::Audio && ch.mode == "out" {
                    // From the level it plays at there, not the layer's own: its volume may move.
                    let level = round3(kino_anim::volume_at(layer, ch.start));
                    let mut fade = json!({
                        "op": "add_animation",
                        "layerId": layer.id,
                        "animation": {
                            "id": free_anim_id(scene, &format!("{}.fade-out", layer.id)),
                            "kind": "out",
                            "name": "Fade out",
                            "start": round3(ch.start),
                            "duration": round3((ch.end - ch.start).max(0.05)),
                            "easing": "ease-out",
                            "from": { "volume": level },
                            "to": { "volume": 0 }
                        }
                    });
                    if let Some(sid) = scene_field(&scene.id) {
                        fade["sceneId"] = json!(sid);
                    }
                    ops.push(fade);
                    continue;
                }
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
                return (Vec::new(), false, Some(format!("Delete layer {item_id}.")));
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
            let sf = scene_field(&scene.id);
            let name = free_layer_id(scene, &format!("{}-plate", layer.id));
            let plate_opacity = opacity.clamp(0.0, 1.0);
            let base_layer_opacity = if layer.opacity > 0.0 {
                layer.opacity
            } else {
                1.0
            };
            let scale_opacity = |v: f64| -> f64 {
                round3((v / base_layer_opacity).clamp(0.0, 1.0) * plate_opacity)
            };
            let mut taken_anims: HashSet<String> = scene
                .layers
                .iter()
                .flat_map(|l| l.animations.iter().map(|a| a.id().to_string()))
                .collect();
            let mut next_anim_id = |suffix: &str| -> String {
                let id = free_unique_id(&taken_anims, &format!("{name}.{suffix}"));
                taken_anims.insert(id.clone());
                id
            };
            let mut timing_ops: Vec<Value> = Vec::new();
            let mut copied_timing = false;
            let mut initial_visible = layer.visible;
            let scale_opacity_keys =
                |keys: &[kino_schema::AnimationKey]| -> Option<Vec<kino_schema::AnimationKey>> {
                    if !keys.iter().any(|k| k.value.contains_key("opacity")) {
                        return None;
                    }
                    let mut out = Vec::with_capacity(keys.len());
                    for k in keys {
                        if let Some(op_v) = k.value.get("opacity").and_then(Value::as_f64) {
                            let mut entry = k.clone();
                            entry.value.clear();
                            entry
                                .value
                                .insert("opacity".to_string(), json!(scale_opacity(op_v)));
                            out.push(entry);
                        }
                    }
                    (!out.is_empty()).then_some(out)
                };
            let push_anim = |ops: &mut Vec<Value>, anim: Value| {
                let mut op = json!({
                    "op": "add_animation",
                    "layerId": name,
                    "animation": anim
                });
                if let Some(ref sid) = sf {
                    op["sceneId"] = json!(sid);
                }
                ops.push(op);
            };
            for anim in &layer.animations {
                match anim {
                    Animation::Show(s) if s.enabled != Some(false) => {
                        copied_timing = true;
                        push_anim(
                            &mut timing_ops,
                            json!({
                                "id": next_anim_id("show"),
                                "kind": "show",
                                "name": "Show",
                                "start": round3(s.start)
                            }),
                        );
                    }
                    Animation::Hide(h) if h.enabled != Some(false) => {
                        copied_timing = true;
                        push_anim(
                            &mut timing_ops,
                            json!({
                                "id": next_anim_id("hide"),
                                "kind": "hide",
                                "name": "Hide",
                                "start": round3(h.start)
                            }),
                        );
                    }
                    Animation::In(t) if t.enabled != Some(false) => {
                        copied_timing = true;
                        let from_op = t
                            .from
                            .get("opacity")
                            .and_then(Value::as_f64)
                            .map(scale_opacity)
                            .unwrap_or(0.0);
                        let to_op =
                            t.to.get("opacity")
                                .and_then(Value::as_f64)
                                .map(scale_opacity)
                                .unwrap_or_else(|| round3(plate_opacity));
                        let mut body = json!({
                            "id": next_anim_id("in"),
                            "kind": "in",
                            "name": "Plate in",
                            "start": round3(t.start),
                            "duration": round3(t.duration),
                            "easing": t.easing,
                            "from": { "opacity": from_op },
                            "to": { "opacity": to_op }
                        });
                        if let Some(fill_mode) = &t.fill {
                            body["fill"] = json!(fill_mode);
                        }
                        if let Some(keys) = t.keys.as_deref().and_then(scale_opacity_keys) {
                            body["keys"] = json!(keys);
                        }
                        push_anim(&mut timing_ops, body);
                    }
                    Animation::Out(t) if t.enabled != Some(false) => {
                        copied_timing = true;
                        let from_op = t
                            .from
                            .get("opacity")
                            .and_then(Value::as_f64)
                            .map(scale_opacity)
                            .unwrap_or_else(|| round3(plate_opacity));
                        let to_op =
                            t.to.get("opacity")
                                .and_then(Value::as_f64)
                                .map(scale_opacity)
                                .unwrap_or(0.0);
                        let mut body = json!({
                            "id": next_anim_id("out"),
                            "kind": "out",
                            "name": "Plate out",
                            "start": round3(t.start),
                            "duration": round3(t.duration),
                            "easing": t.easing,
                            "from": { "opacity": from_op },
                            "to": { "opacity": to_op }
                        });
                        if let Some(fill_mode) = &t.fill {
                            body["fill"] = json!(fill_mode);
                        }
                        if let Some(keys) = t.keys.as_deref().and_then(scale_opacity_keys) {
                            body["keys"] = json!(keys);
                        }
                        push_anim(&mut timing_ops, body);
                    }
                    Animation::Custom(t) if t.enabled != Some(false) => {
                        let has_op_bounds =
                            t.from.contains_key("opacity") || t.to.contains_key("opacity");
                        let scaled_keys = t.keys.as_deref().and_then(scale_opacity_keys);
                        if !has_op_bounds && scaled_keys.is_none() {
                            continue;
                        }
                        copied_timing = true;
                        let mut from_map = Map::new();
                        let mut to_map = Map::new();
                        if let Some(v) = t.from.get("opacity").and_then(Value::as_f64) {
                            from_map.insert("opacity".to_string(), json!(scale_opacity(v)));
                        }
                        if let Some(v) = t.to.get("opacity").and_then(Value::as_f64) {
                            to_map.insert("opacity".to_string(), json!(scale_opacity(v)));
                        }
                        let mut body = json!({
                            "id": next_anim_id("opacity"),
                            "kind": "custom",
                            "name": "Plate opacity",
                            "start": round3(t.start),
                            "duration": round3(t.duration),
                            "easing": t.easing,
                            "from": from_map,
                            "to": to_map
                        });
                        if let Some(fill_mode) = &t.fill {
                            body["fill"] = json!(fill_mode);
                        }
                        if let Some(keys) = scaled_keys {
                            body["keys"] = json!(keys);
                        }
                        push_anim(&mut timing_ops, body);
                    }
                    _ => {}
                }
            }
            // Fallback: if no direct visibility/opacity animations were copied, mirror the
            // item's sampled visible span so the plate never lingers as a static box.
            if !copied_timing
                && let Some(item) = view.item_by_id(item_id)
                && !item.samples.opacity.is_empty()
                && !view.times.is_empty()
            {
                let first_vis = item.samples.opacity.iter().position(|&o| o > 0.01);
                let last_vis = item.samples.opacity.iter().rposition(|&o| o > 0.01);
                if let (Some(first), Some(last)) = (first_vis, last_vis) {
                    if first > 0 {
                        initial_visible = false;
                        push_anim(
                            &mut timing_ops,
                            json!({
                                "id": next_anim_id("show"),
                                "kind": "show",
                                "name": "Show",
                                "start": round3(view.times[first])
                            }),
                        );
                    }
                    if last + 1 < view.times.len() {
                        push_anim(
                            &mut timing_ops,
                            json!({
                                "id": next_anim_id("hide"),
                                "kind": "hide",
                                "name": "Hide",
                                "start": round3(view.times[last + 1])
                            }),
                        );
                    }
                }
            }
            let mut add_op = json!({
                "op": "add_layer",
                "layerType": "rectangle",
                "properties": {
                    "id": name,
                    "name": name,
                    "role": "decor",
                    "visible": initial_visible,
                    "x": box_rect.x0,
                    "y": box_rect.y0,
                    "width": box_rect.width(),
                    "height": box_rect.height(),
                    "fill": fill,
                    "opacity": round3(plate_opacity),
                    "radius": radius
                }
            });
            let mut move_op = json!({
                "op": "move_layers",
                "layerIds": [name],
                "position": "below",
                "referenceId": layer.id
            });
            if let Some(ref sid) = sf {
                add_op["sceneId"] = json!(sid);
                move_op["sceneId"] = json!(sid);
            }
            let mut ops = vec![add_op, move_op];
            ops.extend(timing_ops);
            (ops, *auto, None)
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
            card,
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
            let sf = scene_field(&scene.id);
            let end = start + duration;
            let (fix_dx, fix_dy) = (dx.unwrap_or(0.0), dy.unwrap_or(0.0));
            let moved = fix_dx != 0.0 || fix_dy != 0.0;
            // The layer's own move for a move seen on screen (a nested layer's parent turns it).
            let local = || {
                let (x, y) = world_delta_to_local(layer, scene, fix_dx, fix_dy);
                (x - layer.x, y - layer.y)
            };
            let mut from = Values::new();
            let mut to = Values::new();
            // What the hold changes in a later animation's starting values.
            let mut change = HoldChange::default();
            match technique.as_str() {
                "slow-push" => {
                    let s = scale.unwrap_or(1.04);
                    let (sx, sy) = (round3(state.scale_x), round3(state.scale_y));
                    from.insert("scaleX".into(), json!(sx));
                    from.insert("scaleY".into(), json!(sy));
                    to.insert("scaleX".into(), json!(round3(sx * s)));
                    to.insert("scaleY".into(), json!(round3(sy * s)));
                    change.scale = Some(s);
                    if moved {
                        let (ldx, ldy) = local();
                        let (x, y) = (round3(state.x), round3(state.y));
                        from.insert("x".into(), json!(x));
                        from.insert("y".into(), json!(y));
                        to.insert("x".into(), json!(round3(x + ldx)));
                        to.insert("y".into(), json!(round3(y + ldy)));
                        change.offset = Some((ldx, ldy));
                    }
                }
                "type-kinetic" => {
                    let add = spacing.unwrap_or(4.0);
                    let ls = round3(state.letter_spacing);
                    from.insert("letterSpacing".into(), json!(ls));
                    to.insert("letterSpacing".into(), json!(round3(ls + add)));
                    change.spacing = Some(add);
                }
                _ => {
                    let (ldx, ldy) = local();
                    if fix_dx != 0.0 {
                        let x = round3(state.x);
                        from.insert("x".into(), json!(x));
                        to.insert("x".into(), json!(round3(x + ldx)));
                    }
                    if fix_dy != 0.0 {
                        let y = round3(state.y);
                        from.insert("y".into(), json!(y));
                        to.insert("y".into(), json!(round3(y + ldy)));
                    }
                    change.offset = Some((ldx, ldy));
                }
            }
            let anim_name = match technique.as_str() {
                "slow-push" => "Slow push",
                "type-kinetic" => "Letters spread",
                "drift" => "Drift",
                _ => "Hold motion",
            };
            let update = |id: &str, properties: Value| {
                let mut op = json!({ "op": "update_animation", "layerId": layer.id, "animationId": id, "properties": properties });
                if let Some(sid) = &sf {
                    op["sceneId"] = json!(sid);
                }
                op
            };
            // A slow push that moves, or one on the end card, retargets a scale move already
            // there over most of the hold, in place of a second one on top.
            let held = (technique == "slow-push" && (moved || *card))
                .then(|| {
                    layer
                        .animations
                        .iter()
                        .find_map(|animation| match animation {
                            Animation::Custom(m)
                                if m.keys.is_none()
                                    && m.to.contains_key("scaleX")
                                    && end.min(m.start + m.duration) - start.max(m.start)
                                        >= 0.6 * duration =>
                            {
                                Some(m)
                            }
                            _ => None,
                        })
                })
                .flatten();
            if let Some(held) = held {
                let s = scale.unwrap_or(1.04);
                let mut first: Values = [
                    ("x".to_string(), json!(layer.x)),
                    ("y".to_string(), json!(layer.y)),
                    ("scaleX".to_string(), json!(1)),
                    ("scaleY".to_string(), json!(1)),
                ]
                .into_iter()
                .collect();
                first.extend(held.from.clone());
                let num = |values: &Values, key: &str| values.get(key).and_then(Value::as_f64);
                let mut next = held.to.clone();
                let delta =
                    |key: &str| num(&to, key).unwrap_or(0.0) - num(&from, key).unwrap_or(0.0);
                next.insert(
                    "scaleX".into(),
                    json!(round3(num(&first, "scaleX").unwrap_or(1.0) * s)),
                );
                next.insert(
                    "scaleY".into(),
                    json!(round3(num(&first, "scaleY").unwrap_or(1.0) * s)),
                );
                next.insert(
                    "x".into(),
                    json!(round3(num(&first, "x").unwrap_or(0.0) + delta("x"))),
                );
                next.insert(
                    "y".into(),
                    json!(round3(num(&first, "y").unwrap_or(0.0) + delta("y"))),
                );
                let mut old = first.clone();
                old.extend(held.to.clone());
                let held_end = held.start + held.duration;
                let shift = |values: &Values| -> Values {
                    values
                        .iter()
                        .map(|(key, value)| {
                            let moved = match (value.as_f64(), num(&next, key), num(&old, key)) {
                                (Some(v), Some(n), Some(o)) if key.starts_with("scale") => {
                                    Some(round3(v * (n / if o == 0.0 { 1.0 } else { o })))
                                }
                                (Some(v), Some(n), Some(o)) => Some(round3(v + n - o)),
                                _ => None,
                            };
                            (
                                key.clone(),
                                moved.map_or_else(|| value.clone(), |v| json!(v)),
                            )
                        })
                        .collect()
                };
                let mut ops = vec![update(
                    &held.id,
                    json!({ "easing": easing, "from": first, "to": next }),
                )];
                for animation in &layer.animations {
                    let Some((start, values, keys)) = starting_values(animation) else {
                        continue;
                    };
                    if animation.id() == held.id || start < held_end - 1e-3 {
                        continue;
                    }
                    let shifted = shift(values);
                    if !same_values(&shifted, values) {
                        ops.push(update(animation.id(), keyed_properties(keys, shifted)));
                    }
                }
                return (ops, *auto, None);
            }
            let mut add = json!({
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
            if let Some(sid) = &sf {
                add["sceneId"] = json!(sid);
            }
            let mut ops = vec![add];
            // Animations after the hold start where it ends, not where the layer was.
            for animation in &layer.animations {
                let Some((start, values, keys)) = starting_values(animation) else {
                    continue;
                };
                if start < end - 1e-3 {
                    continue;
                }
                let changed = change.apply(values);
                if !same_values(&changed, values) {
                    ops.push(update(animation.id(), keyed_properties(keys, changed)));
                }
            }
            (ops, *auto, None)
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
                    obj.entry("easing").or_insert_with(|| json!("linear"));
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
                                "layerId": layer.id,
                                "animationId": t.id,
                                "properties": { "start": round3((end_t - t.duration).max(0.0)) }
                            }));
                        }
                        Animation::Hide(h) if h.start > *end_t => {
                            ops.push(json!({
                                "op": "update_animation",
                                "layerId": layer.id,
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
                    if matches!(anim, Animation::In(_) | Animation::Show(_))
                        && anim.start() < *start_t
                    {
                        ops.push(json!({
                            "op": "update_animation",
                            "layerId": layer.id,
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
