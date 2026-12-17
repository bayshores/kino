//! `frame` (`backend/agent/blocks-ops.mjs applyFrame`, `engine/camera.js frameTransform`): the 2D
//! camera. The layer's group (or a new "<layer> camera" group around it, which changes nothing on
//! screen) moves so a region of the layer fills the frame or sits at a spot, as an instant step
//! (cut) or an expo-out move.

use std::collections::{BTreeSet, HashSet};

use kino_anim::{EvalContext, evaluate_layer};
use kino_ops::{parent_matrix_of, world_matrix_of};
use kino_schema::{Animation, Document, Layer, Scene};
use kino_text::FontRegistry;
use serde_json::{Map, Value, json};

use crate::reach_ops::Reached;
use crate::refs::{RefResolver, assign_codes};
use crate::times::{TimeLookup, resolve_at};

pub fn help() -> &'static str {
    "frame {layer, rect:[x, y, w, h], at, to?, cut?, dur?}: the 2D camera. It moves the layer's group (one named \"<layer> camera\" is made around it when it has none; nothing looks different) so the region rect (% of the layer) fills the frame, centered (to:\"center\", the default), or sits with its center at to:[x, y, w] (% of the frame, w its width). cut:true is an instant step at at; else an expo-out move of dur seconds (default 0.7)."
}

fn round(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}

/// Chooses the camera group's id and declares "<layer> camera", so later ops of the same edit
/// can name it. It is only made when the layer is not in a group.
pub fn prepare(obj: &mut Map<String, Value>, resolver: &mut RefResolver) {
    let (Some(layer), Some(scene)) = (
        obj.get("layerId")
            .and_then(Value::as_str)
            .map(str::to_string),
        obj.get("sceneId")
            .and_then(Value::as_str)
            .map(str::to_string),
    ) else {
        return;
    };
    let Some(name) = resolver.layer_name(&layer).map(|n| format!("{n} camera")) else {
        return;
    };
    if resolver.layer_name_taken(&name) {
        return;
    }
    let mut id = format!("{layer}-camera");
    let mut number = 2;
    while resolver.exists(crate::refs::RefKind::Layer, &id) {
        id = format!("{layer}-camera-{number}");
        number += 1;
    }
    resolver.declare_layer(id.clone(), scene, name);
    obj.insert("cameraId".into(), json!(id));
}

fn eval(layer: &Layer, time: f64, fonts: &FontRegistry) -> Layer {
    let ctx = EvalContext {
        fonts: Some(fonts),
        ..EvalContext::layer_default()
    };
    evaluate_layer(layer, time, &ctx).unwrap_or_else(|_| layer.clone())
}

/// The layers a camera group must carry with its footage: its cut-outs and anything stacked
/// between them (`cutoutSpan`); a cut-out left behind would stay still while the shot moves.
fn cutout_span(scene: &Scene, layer: &Layer) -> Vec<String> {
    let roots: Vec<&Layer> = scene
        .layers
        .iter()
        .filter(|l| l.parent_id.is_none())
        .collect();
    let mut ids: HashSet<String> = roots
        .iter()
        .filter(|l| l.extra.get("cutoutOf").and_then(Value::as_str) == Some(layer.id.as_str()))
        .map(|l| l.id.clone())
        .collect();
    for entry in scene.moves.iter().flatten() {
        if entry.name == "masked-type"
            && entry.settings.get("layer").and_then(Value::as_str) == Some(layer.id.as_str())
            && let Some(subject) = entry.settings.get("subject").and_then(Value::as_str)
        {
            ids.insert(subject.to_string());
        }
    }
    let places: Vec<usize> = roots
        .iter()
        .enumerate()
        .filter(|(_, l)| ids.contains(&l.id))
        .map(|(i, _)| i)
        .collect();
    let Some(at) = roots.iter().position(|l| l.id == layer.id) else {
        return Vec::new();
    };
    if places.is_empty() {
        return Vec::new();
    }
    let low = places.iter().copied().chain([at]).min().unwrap_or(at);
    let high = places.iter().copied().chain([at]).max().unwrap_or(at);
    roots[low..=high]
        .iter()
        .filter(|l| l.id != layer.id)
        .map(|l| l.id.clone())
        .collect()
}

/// The group values {x, y, scaleX, scaleY} that show `rect` (% of the layer's own box) at `to`
/// (`engine/camera.js frameTransform`), in the group's parent's space.
fn frame_transform(
    group: &Layer,
    geometry: &Layer,
    layers: &[Layer],
    rect: [f64; 4],
    to: Option<[f64; 3]>,
    frame: (f64, f64),
) -> Result<[f64; 4], String> {
    let label = if group.name.is_empty() {
        &group.id
    } else {
        &group.name
    };
    if group.rotation != 0.0 || group.skew_x != 0.0 || group.skew_y.unwrap_or(0.0) != 0.0 {
        return Err(format!(
            "frame needs an unrotated group; {label} is rotated or skewed."
        ));
    }
    let from_group = world_matrix_of(group, layers)
        .inverse()
        .ok_or_else(|| format!("{label} is scaled to zero."))?;
    let relative = from_group.multiply(world_matrix_of(geometry, layers));
    let [rx, ry, rw, rh] = rect.map(|v| v / 100.0);
    let corners: Vec<_> = [(rx, ry), (rx + rw, ry), (rx, ry + rh), (rx + rw, ry + rh)]
        .iter()
        .map(|(u, v)| relative.transform_point(u * geometry.width, v * geometry.height))
        .collect();
    let left = corners.iter().map(|c| c.x).fold(f64::INFINITY, f64::min);
    let right = corners
        .iter()
        .map(|c| c.x)
        .fold(f64::NEG_INFINITY, f64::max);
    let top = corners.iter().map(|c| c.y).fold(f64::INFINITY, f64::min);
    let bottom = corners
        .iter()
        .map(|c| c.y)
        .fold(f64::NEG_INFINITY, f64::max);
    let (width, height) = (right - left, bottom - top);
    if width < 1e-6 || height < 1e-6 {
        return Err("rect has no size on the layer.".into());
    }
    let (tx, ty, scale) = match to {
        None => (
            frame.0 / 2.0,
            frame.1 / 2.0,
            (frame.0 / width).min(frame.1 / height),
        ),
        Some([x, y, w]) => (
            x / 100.0 * frame.0,
            y / 100.0 * frame.1,
            w / 100.0 * frame.0 / width,
        ),
    };
    let parent = parent_matrix_of(group, layers);
    let to_parent = parent
        .inverse()
        .ok_or_else(|| format!("{label}'s parent is scaled to zero."))?;
    let spot = to_parent.transform_point(tx, ty);
    let scale = scale / parent.0[0].hypot(parent.0[1]);
    let center = ((left + right) / 2.0, (top + bottom) / 2.0);
    let (px, py) = match group.anchor {
        Some(_) => kino_geom::matrix::pivot_of(group.width, group.height, group.anchor),
        None => (group.width / 2.0, group.height / 2.0),
    };
    Ok([
        round(spot.x - scale * center.0 - px + scale * px, 2),
        round(spot.y - scale * center.1 - py + scale * py, 2),
        round(scale, 4),
        round(scale, 4),
    ])
}

fn custom(
    id: String,
    name: &str,
    start: f64,
    duration: f64,
    easing: Value,
    from: Value,
    to: Value,
) -> Result<Animation, String> {
    serde_json::from_value(json!({
        "id": id, "name": name, "kind": "custom", "start": start, "duration": duration,
        "easing": easing, "unit": "layer", "stagger": 0, "order": "forward", "from": from, "to": to,
    }))
    .map_err(|e| format!("frame could not make its move: {e}"))
}

/// A ui-plane's swing flat inside the framed group: the camera goes home over it, so the plane
/// lands flat at 90% of the frame (`engine/blocks/moves/plane.js homeCamera`).
fn home_camera(
    group: &mut Layer,
    layers: &[Layer],
    frame: (f64, f64),
    fonts: &FontRegistry,
) -> Result<usize, String> {
    let kept: Vec<Animation> = group
        .animations
        .iter()
        .filter(|a| a.name() != "Camera home")
        .cloned()
        .collect();
    let own = |a: &Animation| a.id().ends_with(".plane-flat");
    let mut swings: Vec<(&Layer, &Animation)> = layers
        .iter()
        .filter(|l| l.parent_id.as_deref() == Some(group.id.as_str()))
        .flat_map(|child| {
            child
                .animations
                .iter()
                .filter(|a| a.name() == "Swing flat")
                .map(move |a| (child, a))
        })
        .collect();
    swings.sort_by_key(|(_, a)| !own(a));
    let mut homes: Vec<Animation> = Vec::new();
    for (child, swing) in swings {
        if homes.iter().any(|h| h.start() == swing.start()) {
            continue;
        }
        let mut before = group.clone();
        before.animations = kept
            .iter()
            .filter(|a| a.start() < swing.start())
            .cloned()
            .collect();
        let now = eval(&before, swing.start(), fonts);
        let raw = serde_json::to_value(swing).unwrap_or_default();
        let (sx, sy) = (
            raw["to"]["x"].as_f64().unwrap_or(0.0),
            raw["to"]["y"].as_f64().unwrap_or(0.0),
        );
        let from = json!({ "x": round(now.x, 2), "y": round(now.y, 2), "scaleX": round(now.scale_x, 4), "scaleY": round(now.scale_y, 4) });
        let (tx, ty) = (
            round(frame.0 / 2.0 - (sx + child.width / 2.0), 2),
            round(frame.1 / 2.0 - (sy + child.height / 2.0), 2),
        );
        if (now.x - tx).abs() < 0.5
            && (now.y - ty).abs() < 0.5
            && (now.scale_x - 1.0).abs() < 1e-3
            && (now.scale_y - 1.0).abs() < 1e-3
        {
            continue;
        }
        let id = if own(swing) {
            format!("{}.camera-home", swing.id().trim_end_matches(".plane-flat"))
        } else {
            format!("{}.home-{}", group.id, homes.len() + 1)
        };
        homes.push(custom(
            id,
            "Camera home",
            swing.start(),
            raw["duration"].as_f64().unwrap_or(0.0),
            raw["easing"].clone(),
            from,
            json!({ "x": tx, "y": ty, "scaleX": 1, "scaleY": 1 }),
        )?);
    }
    let count = homes.len();
    group.animations = kept.into_iter().chain(homes).collect();
    Ok(count)
}

pub async fn apply(
    svc: &crate::AgentService,
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<Reached, String> {
    let bundled;
    let fonts = match fonts {
        Some(f) => f,
        None => {
            bundled = FontRegistry::with_bundled();
            &bundled
        }
    };
    let layer_id = op
        .get("layerId")
        .and_then(Value::as_str)
        .ok_or("frame needs layer.")?;
    let rect: Vec<f64> = op
        .get("rect")
        .and_then(Value::as_array)
        .map(|r| r.iter().filter_map(Value::as_f64).collect())
        .unwrap_or_default();
    let rect: [f64; 4] = match rect.as_slice() {
        [x, y, w, h] if *w > 0.0 && *h > 0.0 => [*x, *y, *w, *h],
        _ => return Err("frame rect is [x, y, w, h] in % of the layer, w and h above 0.".into()),
    };
    let to = match op.get("to") {
        None | Some(Value::Null) => None,
        Some(Value::String(s)) if s == "center" => None,
        Some(Value::Array(items)) if items.len() == 3 && items.iter().all(Value::is_number) => {
            Some([0, 1, 2].map(|i| items[i].as_f64().unwrap_or(0.0)))
        }
        _ => return Err("frame to is \"center\" or [x, y, w] in % of the frame.".into()),
    };
    let at = op
        .get("at")
        .ok_or("frame needs at: when the camera arrives.")?;
    let mut next = doc.clone();
    let scene_index = next
        .scenes
        .iter()
        .position(|s| s.layers.iter().any(|l| l.id == layer_id))
        .ok_or_else(|| format!("No layer \"{layer_id}\"."))?;
    if let Some(wanted) = op.get("sceneId").and_then(Value::as_str)
        && wanted != next.scenes[scene_index].id
    {
        return Err(format!("{layer_id} is not in scene {wanted}."));
    }
    let mut notes = Vec::new();
    let scene_id = next.scenes[scene_index].id.clone();
    let layer = next.scenes[scene_index]
        .layers
        .iter()
        .find(|l| l.id == layer_id)
        .cloned()
        .ok_or("No layer.")?;
    let parent = layer
        .parent_id
        .as_ref()
        .and_then(|p| next.scenes[scene_index].layers.iter().find(|l| &l.id == p))
        .map(|g| g.id.clone());
    let group_id = match parent {
        Some(id) => id,
        None => {
            let scene = &next.scenes[scene_index];
            let falloff = scene.layers.iter().filter(|item| {
                item.parent_id.is_none()
                    && item
                        .move_ref
                        .as_ref()
                        .is_some_and(|m| m.name == "ui-plane" && m.part == "falloff")
                    && item.move_ref.as_ref().is_some_and(|m| {
                        layer
                            .animations
                            .iter()
                            .any(|a| a.id().starts_with(&format!("{}.plane-", m.instance)))
                    })
            });
            let carried = cutout_span(scene, &layer);
            let mut ids = vec![layer.id.clone()];
            for id in falloff.map(|l| l.id.clone()).chain(carried.iter().cloned()) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
            let name = format!(
                "{} camera",
                if layer.name.is_empty() {
                    &layer.id
                } else {
                    &layer.name
                }
            );
            let wanted = op.get("cameraId").and_then(Value::as_str);
            let made =
                kino_ops::group_layers(&next, &scene_id, &ids, Some(&name), wanted, Some(fonts))
                    .map_err(|e| e.to_string())?;
            next.scenes[scene_index].layers = made.layers;
            let mut carried_names = vec![layer.name.clone()];
            carried_names.extend(
                carried
                    .iter()
                    .filter_map(|id| next.scenes[scene_index].layers.iter().find(|l| &l.id == id))
                    .map(|l| l.name.clone()),
            );
            notes.push(format!(
                "frame: made the camera group {name} around {} (nothing looks different)",
                carried_names.join(", ")
            ));
            made.group_id
        }
    };
    let state = svc
        .agent_state()
        .read(&doc.id)
        .await
        .map_err(|e| e.to_string())?;
    let codes = assign_codes(&state.codes, &next, &Default::default());
    let resolver = RefResolver::new(&next, &codes);
    let scene = &next.scenes[scene_index];
    let time = resolve_at(
        at,
        &TimeLookup {
            doc: &next,
            scene,
            fonts,
            resolver: &resolver,
            skip: BTreeSet::new(),
        },
    )?;
    if time < 0.0 || time >= scene.duration {
        return Err(format!(
            "at is {} s, outside the scene (0 to {} s).",
            round(time, 3),
            round(scene.duration, 3)
        ));
    }
    let frame = (scene.width, scene.height);
    let group = scene
        .layers
        .iter()
        .find(|l| l.id == group_id)
        .cloned()
        .ok_or("The camera group is gone.")?;
    let geometry = kino_ops::geometry_of(&layer, &next.scenes, Some(fonts));
    let target = frame_transform(&group, &geometry, &scene.layers, rect, to, frame)?;
    if !(0.05..=40.0).contains(&target[2]) {
        return Err(format!(
            "That framing scales {} by {}; pick a rect between about 3% and 100% of the layer.",
            group.name, target[2]
        ));
    }
    let now = eval(&group, time, fonts);
    let from = json!({ "x": round(now.x, 2), "y": round(now.y, 2), "scaleX": round(now.scale_x, 4), "scaleY": round(now.scale_y, 4) });
    let to_value =
        json!({ "x": target[0], "y": target[1], "scaleX": target[2], "scaleY": target[3] });
    let ratio = round(
        target[2] / if now.scale_x != 0.0 { now.scale_x } else { 1.0 },
        2,
    );
    let taken: HashSet<&str> = scene
        .layers
        .iter()
        .flat_map(|l| l.animations.iter().map(|a| a.id()))
        .collect();
    let mut anim_id = format!("{group_id}.frame");
    let mut number = 2;
    while taken.contains(anim_id.as_str()) {
        anim_id = format!("{group_id}.frame-{number}");
        number += 1;
    }
    let cut = op.get("cut").and_then(Value::as_bool) == Some(true);
    let rect_words = rect
        .iter()
        .map(|v| v.to_string())
        .collect::<Vec<_>>()
        .join(", ");
    let duration_left = scene.duration - time;
    let layers_snapshot = scene.layers.clone();
    let target_layer = next.scenes[scene_index]
        .layers
        .iter_mut()
        .find(|l| l.id == group_id)
        .ok_or("The camera group is gone.")?;
    if cut && time < 0.001 {
        // A cut at the scene's start has no frame before it: the group starts framed.
        (
            target_layer.x,
            target_layer.y,
            target_layer.scale_x,
            target_layer.scale_y,
        ) = (target[0], target[1], target[2], target[3]);
        notes.push(format!(
            "frame {} [{rect_words}] at 0 s: {} starts at {ratio}x of its framing before",
            layer.name, target_layer.name
        ));
    } else {
        // A cut is an instant step that ends at `at`, so the frame at that time shows the new framing.
        let start = if cut {
            round((time - 0.001).max(0.0), 3)
        } else {
            round(time, 3)
        };
        let duration = if cut {
            0.001
        } else {
            op.get("dur")
                .and_then(Value::as_f64)
                .unwrap_or(0.7)
                .min(round(duration_left, 3))
        };
        let easing = if cut {
            json!("linear")
        } else {
            json!("expo-out")
        };
        let name = if cut { "Camera cut" } else { "Camera move" };
        target_layer.animations.push(custom(
            anim_id, name, start, duration, easing, from, to_value,
        )?);
        notes.push(format!(
            "frame {} [{rect_words}] at {} s: {} on {} to {ratio}x of its framing before",
            layer.name,
            round(time, 3),
            if cut {
                "cut".to_string()
            } else {
                format!("{} s move", round(duration, 3))
            },
            target_layer.name
        ));
    }
    let mut group_now = target_layer.clone();
    if home_camera(&mut group_now, &layers_snapshot, frame, fonts)? > 0 {
        notes.push(format!("frame: {} goes home over the ui-plane swing, so the plane lands flat at 90% of the frame", group_now.name));
    }
    *target_layer = group_now;
    Ok(Reached {
        document: next,
        notes,
    })
}
