//! Component extraction/detachment, component override patching & remapping, scene duplication,
//! layer duplication (single + repeated layouts), clip splitting, and media replacement.
//!
//! Ports `engine/sceneLayout.js`, `engine/createComponent.js`, `engine/linkedComponents.js`
//! (`detachComponent`), `engine/sceneDuplication.js`, `engine/duplicate.js`, `engine/splitLayer.js`,
//! `engine/mediaPlay.js`, and `engine/replaceMedia.js`.

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_anim::{
    EvalContext, ExpandComponentsOptions, MAX_OVERRIDES_PER_INSTANCE, MIN_PLAY_SECONDS,
    OverrideMap, animates_speed, animation_playback_length, apply_component_override,
    component_path_problem, create_component_instance, effective_media_duration, evaluate_layer,
    expand_components, flatten_animations, has_media_play, is_gif_layer, is_reversed,
    max_play_duration, max_play_offset, media_sound_time, overridable_keys, resolve_component_path,
    visible_by_operations,
};
use kino_schema::{
    Animation, ComponentPlayback, ComponentVisibility, Document, Layer, LayerType,
    MAX_MEDIA_SECONDS, MAX_TIME, MediaFreeze, Paint, SCENE_GAP, Scene, create_scene_with_id,
    parse_document_value,
};
use kino_text::FontRegistry;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::OpsError;
use crate::animations::{fresh_animation_ids, map_animation_tree};
use crate::clipboard::{duplicate_layers, rebase_values};
use crate::grouping::group_layers;
use crate::transform::{move_layer_by_world_delta, selection_box, transform_targets};

fn round3(value: f64) -> f64 {
    let v = (value * 1000.0).round() / 1000.0;
    if v == 0.0 { 0.0 } else { v }
}

fn round6(value: f64) -> f64 {
    let v = (value * 1e6).round() / 1e6;
    if v == 0.0 { 0.0 } else { v }
}

fn label(layer: &Layer) -> String {
    let name = if layer.name.is_empty() {
        &layer.id
    } else {
        &layer.name
    };
    format!("\u{201C}{name}\u{201D}")
}

fn parse_doc(doc: &Document) -> Result<Document, OpsError> {
    let val = serde_json::to_value(doc)
        .map_err(|e| OpsError::Operation(format!("Failed to serialize document: {e}")))?;
    Ok(parse_document_value(val)?)
}

// ---------------------------------------------------------------------------
// Scene layout (`engine/sceneLayout.js`)
// ---------------------------------------------------------------------------

/// Presentation rectangle of one scene artboard.
#[derive(Debug, Clone, PartialEq)]
pub struct SceneRect {
    pub id: String,
    pub left: f64,
    pub top: f64,
    pub width: f64,
    pub height: f64,
}

/// Compute artboard rectangles for all scenes (`engine/sceneLayout.js sceneRectangles`).
pub fn scene_rectangles(scenes: &[Scene]) -> Vec<SceneRect> {
    let mut right = 0.0;
    let center_y = scenes
        .first()
        .map(|s| s.canvas_y.unwrap_or(0.0) + s.height / 2.0)
        .unwrap_or(180.0);
    scenes
        .iter()
        .map(|scene| {
            let left = scene.canvas_x.unwrap_or(right);
            let top = scene.canvas_y.unwrap_or(center_y - scene.height / 2.0);
            right = right.max(left + scene.width + SCENE_GAP);
            SceneRect {
                id: scene.id.clone(),
                left,
                top,
                width: scene.width,
                height: scene.height,
            }
        })
        .collect()
}

/// Next free `(canvas_x, canvas_y)` position to the right of existing scenes.
pub fn next_scene_position(scenes: &[Scene]) -> (f64, f64) {
    let rects = scene_rectangles(scenes);
    let Some(rightmost) = rects.iter().max_by(|a, b| {
        (a.left + a.width)
            .partial_cmp(&(b.left + b.width))
            .unwrap_or(std::cmp::Ordering::Equal)
    }) else {
        return (0.0, 0.0);
    };
    (rightmost.left + rightmost.width + SCENE_GAP, rightmost.top)
}

// ---------------------------------------------------------------------------
// Component overrides patching & remapping (`engine/componentOverrides.js`)
// ---------------------------------------------------------------------------

/// Merge `patch` into `instance.component_overrides` (or replace when `replace == true`).
pub fn component_overrides_with_patch(
    instance: &Layer,
    scenes_by_id: &HashMap<&str, &Scene>,
    patch: &OverrideMap,
    replace: bool,
) -> Result<OverrideMap, OpsError> {
    if instance.layer_type != LayerType::Component {
        return Err(OpsError::Operation(
            "set_component_overrides needs layerId: the ID of a component instance.".to_string(),
        ));
    }
    let mut next: OverrideMap = if replace {
        BTreeMap::new()
    } else {
        instance.component_overrides.clone().unwrap_or_default()
    };

    for (path, entry) in patch {
        if let Some(problem) = component_path_problem(path) {
            return Err(OpsError::Operation(format!(
                "set_component_overrides: \"{path}\" is not a component path: it {problem}."
            )));
        }
        let resolved = resolve_component_path(instance, scenes_by_id, path).ok_or_else(|| {
            OpsError::Operation(format!(
                "set_component_overrides: component path \"{path}\" was not found in component instance \"{}\".",
                instance.name
            ))
        })?;
        let allowed: HashSet<&str> = overridable_keys(resolved.layer.layer_type)
            .into_iter()
            .collect();
        let target_entry = next.entry(path.clone()).or_default();
        for (key, value) in entry {
            if !allowed.contains(key.as_str()) {
                return Err(OpsError::Operation(format!(
                    "set_component_overrides: \"{key}\" cannot be overridden on {} layer \"{}\".",
                    resolved.layer.layer_type.as_str(),
                    resolved.layer.name
                )));
            }
            if value.is_null() && key != "shadow" && key != "cornerRadii" {
                target_entry.remove(key);
            } else {
                target_entry.insert(key.clone(), value.clone());
            }
        }
        if target_entry.is_empty() {
            next.remove(path);
        }
    }

    if next.len() > MAX_OVERRIDES_PER_INSTANCE {
        return Err(OpsError::Operation(format!(
            "A component instance may have at most {MAX_OVERRIDES_PER_INSTANCE} overrides."
        )));
    }
    Ok(next)
}

/// Remove specified component paths (or all when `paths == None`) from `overrides`.
pub fn component_overrides_without(
    overrides: Option<&OverrideMap>,
    paths: Option<&[String]>,
) -> OverrideMap {
    let Some(cur) = overrides else {
        return BTreeMap::new();
    };
    let Some(remove) = paths else {
        return BTreeMap::new();
    };
    let drop_set: HashSet<&str> = remove.iter().map(String::as_str).collect();
    cur.iter()
        .filter(|(k, _)| !drop_set.contains(k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect()
}

/// Remove specific property keys from one component path entry in `overrides`.
pub fn component_overrides_without_keys(
    overrides: &OverrideMap,
    path: &str,
    keys: &[&str],
) -> OverrideMap {
    let mut next = overrides.clone();
    if let Some(entry) = next.get_mut(path) {
        for &k in keys {
            entry.remove(k);
        }
        if entry.is_empty() {
            next.remove(path);
        }
    }
    next
}

/// Remap component override paths when layer IDs inside referenced component scenes change.
pub fn remap_component_overrides(
    overrides: &OverrideMap,
    root_scene_id: &str,
    scenes_by_id: &HashMap<&str, &Scene>,
    scene_layer_maps: &HashMap<String, HashMap<String, String>>,
) -> OverrideMap {
    let mut out = BTreeMap::new();
    for (path, entry) in overrides {
        let segments: Vec<&str> = path.split('/').collect();
        let mut current_scene_id = root_scene_id;
        let mut remapped_segments = Vec::with_capacity(segments.len());
        for seg in segments {
            let mapped = scene_layer_maps
                .get(current_scene_id)
                .and_then(|m| m.get(seg))
                .cloned()
                .unwrap_or_else(|| seg.to_string());
            remapped_segments.push(mapped);
            if let Some(scene) = scenes_by_id.get(current_scene_id)
                && let Some(layer) = scene.layers.iter().find(|l| l.id == seg)
                && let Some(next_cid) = layer.component_scene_id.as_deref()
            {
                current_scene_id = next_cid;
            }
        }
        out.insert(remapped_segments.join("/"), entry.clone());
    }
    out
}

/// Collect synthetic overridden layers referenced by component instances (for media/font tracking).
pub fn override_references(layers: &[Layer], scenes: &[Scene]) -> Vec<Layer> {
    let scenes_by_id: HashMap<&str, &Scene> = scenes.iter().map(|s| (s.id.as_str(), s)).collect();
    let mut out = Vec::new();
    for layer in layers {
        if layer.layer_type != LayerType::Component {
            continue;
        }
        let Some(ref overrides) = layer.component_overrides else {
            continue;
        };
        for (path, entry) in overrides {
            if let Some(resolved) = resolve_component_path(layer, &scenes_by_id, path) {
                out.push(apply_component_override(&resolved.inherited, entry));
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Component extraction & detachment (`createComponent.js`, `linkedComponents.js`)
// ---------------------------------------------------------------------------

fn contents_of(layers: &[Layer], group_id: &str) -> HashSet<String> {
    let mut children: HashMap<Option<&str>, Vec<&str>> = HashMap::new();
    for layer in layers {
        children
            .entry(layer.parent_id.as_deref())
            .or_default()
            .push(layer.id.as_str());
    }
    let mut included: HashSet<String> = HashSet::new();
    included.insert(group_id.to_string());
    let mut queue: Vec<String> = vec![group_id.to_string()];
    let mut idx = 0usize;
    while idx < queue.len() {
        let cur = queue[idx].clone();
        idx += 1;
        if let Some(kids) = children.get(&Some(cur.as_str())) {
            for &kid in kids {
                if included.insert(kid.to_string()) {
                    queue.push(kid.to_string());
                }
            }
        }
    }
    included.remove(group_id);
    included
}

/// Result of `create_component_from_layers`.
#[derive(Debug, Clone)]
pub struct CreateComponentResult {
    pub document: Document,
    pub component_scene_id: String,
    pub instance_id: String,
}

/// Extract selected layers into a new main component scene and replace them with a linked instance
/// (`engine/createComponent.js`).
pub fn create_component_from_layers(
    document: &Document,
    scene_id: &str,
    layer_ids: &[String],
    name: Option<&str>,
    component_scene_id: Option<&str>,
    instance_id: Option<&str>,
    fonts: Option<&FontRegistry>,
) -> Result<CreateComponentResult, OpsError> {
    if let Some(n) = name
        && (n.trim().is_empty() || n.chars().count() > 256)
    {
        return Err(OpsError::Operation(
            "Can't create component: name must be text of 1 to 256 characters.".to_string(),
        ));
    }
    if layer_ids.is_empty() || layer_ids.len() > 5000 {
        return Err(OpsError::Operation(
            "Can't create component: select 1 to 5000 layer IDs.".to_string(),
        ));
    }

    let comp_id = component_scene_id
        .map(String::from)
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let inst_id = instance_id
        .map(String::from)
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    let grouped = group_layers(document, scene_id, layer_ids, None, Some(&inst_id), fonts)
        .map_err(|e| {
            let msg = e.to_string();
            let clean = msg
                .strip_prefix("operation error: Can't group: ")
                .or_else(|| msg.strip_prefix("Can't group: "))
                .unwrap_or(&msg);
            OpsError::Operation(format!("Can't create component: {clean}"))
        })?;

    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;
    let group = grouped
        .layers
        .iter()
        .find(|l| l.id == grouped.group_id)
        .cloned()
        .unwrap();

    let unique_selected: Vec<&String> = {
        let mut seen = HashSet::new();
        layer_ids
            .iter()
            .filter(|id| seen.insert(id.as_str()))
            .collect()
    };
    let component_name = match name {
        Some(n) => n.to_string(),
        None if unique_selected.len() == 1 => scene
            .layers
            .iter()
            .find(|l| l.id == *unique_selected[0])
            .map(|l| l.name.clone())
            .unwrap_or_else(|| "Component".to_string()),
        None => format!(
            "Component {}",
            document.scenes.iter().filter(|s| s.is_component).count() + 1
        ),
    };

    let included = contents_of(&grouped.layers, &group.id);

    // Update existing instance overrides if extracting from an existing main component.
    let mut updated_overrides: HashMap<String, OverrideMap> = HashMap::new();
    if scene.is_component {
        let scenes_by_id: HashMap<&str, &Scene> =
            document.scenes.iter().map(|s| (s.id.as_str(), s)).collect();
        let original_by_id: HashMap<&str, &Layer> =
            scene.layers.iter().map(|l| (l.id.as_str(), l)).collect();
        let roots: HashMap<&str, &Layer> = grouped
            .layers
            .iter()
            .filter(|l| l.parent_id.as_deref() == Some(group.id.as_str()))
            .map(|l| (l.id.as_str(), l))
            .collect();
        let different_parents = roots
            .keys()
            .any(|id| original_by_id[id].parent_id != group.parent_id);

        let mut scene_layer_maps: HashMap<String, HashMap<String, String>> = HashMap::new();
        let inner_map: HashMap<String, String> = included
            .iter()
            .map(|id| (id.clone(), format!("{}/{id}", group.id)))
            .collect();
        scene_layer_maps.insert(scene.id.clone(), inner_map);

        for src_scene in &document.scenes {
            for inst in &src_scene.layers {
                if inst.layer_type != LayerType::Component {
                    continue;
                }
                let Some(ref ov) = inst.component_overrides else {
                    continue;
                };
                let cid = inst.component_scene_id.as_deref().unwrap_or("");
                let mut remapped =
                    remap_component_overrides(ov, cid, &scenes_by_id, &scene_layer_maps);
                for (path, entry) in ov {
                    let resolved = resolve_component_path(inst, &scenes_by_id, path);
                    let touches_scene = cid == scene.id
                        || resolved.as_ref().is_some_and(|r| {
                            r.chain
                                .iter()
                                .any(|scene_or_layer| scene_or_layer == &scene.id)
                        });
                    if different_parents && touches_scene {
                        return Err(OpsError::Operation(
                            "Can't create component: this main component has instance overrides; extracting layers from different parents could change them. Select layers that share a parent, or detach the affected instances first."
                                .to_string(),
                        ));
                    }
                    if let Some(res) = resolved
                        && let Some(root) = roots.get(res.layer.id.as_str()).copied()
                    {
                        let mut single = BTreeMap::new();
                        single.insert(path.clone(), entry.clone());
                        let mapped = remap_component_overrides(
                            &single,
                            cid,
                            &scenes_by_id,
                            &scene_layer_maps,
                        );
                        if let Some(new_path) = mapped.keys().next()
                            && let Some(next_entry) = remapped.get_mut(new_path)
                        {
                            let orig = original_by_id[root.id.as_str()];
                            if let Some(vx) = entry.get("x").and_then(Value::as_f64) {
                                next_entry
                                    .insert("x".to_string(), Value::from(vx + root.x - orig.x));
                            }
                            if let Some(vy) = entry.get("y").and_then(Value::as_f64) {
                                next_entry
                                    .insert("y".to_string(), Value::from(vy + root.y - orig.y));
                            }
                        }
                    }
                }
                updated_overrides.insert(inst.id.clone(), remapped);
            }
        }
    }

    let comp_layers: Vec<Layer> = grouped
        .layers
        .iter()
        .filter(|l| included.contains(&l.id))
        .map(|l| {
            let mut moved = l.clone();
            if moved.parent_id.as_deref() == Some(group.id.as_str()) {
                moved.parent_id = None;
            }
            if matches!(moved.layer_type, LayerType::Video | LayerType::Audio)
                && !effective_media_duration(&moved).is_finite()
            {
                moved.media_duration = (scene.duration - moved.media_start).max(1.0 / 60.0);
            }
            moved
        })
        .collect();

    let mut component = create_scene_with_id(&comp_id);
    component.name = component_name.clone();
    component.is_component = true;
    component.width = group.width.ceil().max(1.0);
    component.height = group.height.ceil().max(1.0);
    component.duration = scene.duration;
    component.component_playback = Some(ComponentPlayback::Scene);
    component.background = Paint::Solid("#ffffff".to_string());
    component.background_enabled = false;
    component.layers = comp_layers;

    let mut instance = create_component_instance(&component, &inst_id, 0.0)
        .map_err(|e| OpsError::Operation(format!("Can't create component: {e}")))?;
    instance.name = component_name;
    instance.x = group.x;
    instance.y = group.y;
    instance.parent_id = group.parent_id.clone();
    instance.clip_content = false;
    instance.component_visibility = Some(ComponentVisibility::Both);

    let remaining: Vec<Layer> = grouped
        .layers
        .into_iter()
        .filter(|l| !included.contains(&l.id))
        .map(|l| {
            if l.id == group.id {
                instance.clone()
            } else {
                l
            }
        })
        .collect();

    let mut next_scenes = Vec::with_capacity(document.scenes.len() + 1);
    for item in &document.scenes {
        if item.id == scene_id {
            let mut s = item.clone();
            s.layers = remaining.clone();
            next_scenes.push(s);
            next_scenes.push(component.clone());
        } else {
            next_scenes.push(item.clone());
        }
    }
    for s in &mut next_scenes {
        for layer in &mut s.layers {
            if let Some(ov) = updated_overrides.get(&layer.id) {
                layer.component_overrides = if ov.is_empty() {
                    None
                } else {
                    Some(ov.clone())
                };
            }
        }
    }

    let mut next_doc = document.clone();
    next_doc.scenes = next_scenes;
    let validated = parse_doc(&next_doc)
        .map_err(|e| OpsError::Operation(format!("Can't create component: {e}")))?;

    Ok(CreateComponentResult {
        document: validated,
        component_scene_id: comp_id,
        instance_id: inst_id,
    })
}

/// Detach a linked component instance in `scene_id` into concrete editable layers with fresh IDs
/// (`engine/linkedComponents.js detachComponent`).
pub fn detach_component(
    document: &Document,
    scene_id: &str,
    layer_id: &str,
    fonts: Option<&FontRegistry>,
) -> Result<Document, OpsError> {
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| {
            OpsError::Operation(format!(
                "Component error: scene \"{scene_id}\" was not found."
            ))
        })?;
    let is_component = scene
        .layers
        .iter()
        .any(|l| l.id == layer_id && l.layer_type == LayerType::Component);
    if !is_component {
        return Err(OpsError::Operation(format!(
            "Component error: component instance \"{layer_id}\" was not found in scene \"{scene_id}\"."
        )));
    }
    let opts = ExpandComponentsOptions {
        selected_id: Some(layer_id),
        fresh_ids: true,
        fonts,
        camera: false,
    };
    let detached_scene = expand_components(document, scene_id, &opts)
        .map_err(|e| OpsError::Operation(e.to_string()))?;
    let mut next = document.clone();
    if let Some(slot) = next.scenes.iter_mut().find(|s| s.id == scene_id) {
        *slot = detached_scene;
    }
    Ok(next)
}

// ---------------------------------------------------------------------------
// Scene duplication (`engine/sceneDuplication.js`)
// ---------------------------------------------------------------------------

/// Result of `duplicate_scene_in_document`.
#[derive(Debug, Clone)]
pub struct DuplicateSceneResult {
    pub document: Document,
    pub scene_id: String,
}

/// Duplicate a scene with fresh layer/animation IDs (or linked instance for main components)
/// (`engine/sceneDuplication.js`).
pub fn duplicate_scene_in_document(
    document: &Document,
    scene_id: &str,
) -> Result<DuplicateSceneResult, OpsError> {
    let source = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;
    let (cx, cy) = next_scene_position(&document.scenes);
    let new_id = Uuid::new_v4().to_string();
    let mut scene = create_scene_with_id(&new_id);
    scene.name = format!("Scene {}", document.scenes.len() + 1);
    scene.width = source.width;
    scene.height = source.height;
    scene.duration = source.duration;
    scene.background = source.background.clone();
    scene.background_enabled = source.background_enabled;
    scene.aspect_locked = source.aspect_locked;
    scene.canvas_x = Some(cx);
    scene.canvas_y = Some(cy);
    scene.component_playback = source.component_playback;
    scene.background_animations = source
        .background_animations
        .iter()
        .map(fresh_animation_ids)
        .collect();

    if source.is_component {
        let mut inst = create_component_instance(source, Uuid::new_v4().to_string(), 0.0)
            .map_err(|e| OpsError::Operation(e.to_string()))?;
        inst.x = 0.0;
        inst.y = 0.0;
        inst.component_background_enabled = Some(false);
        scene.layers = vec![inst];
    } else {
        let id_map: HashMap<&str, String> = source
            .layers
            .iter()
            .map(|l| (l.id.as_str(), Uuid::new_v4().to_string()))
            .collect();
        scene.layers = source
            .layers
            .iter()
            .map(|layer| {
                let mut copy = layer.clone();
                copy.id = id_map[layer.id.as_str()].clone();
                copy.parent_id = layer
                    .parent_id
                    .as_deref()
                    .and_then(|pid| id_map.get(pid).cloned());
                copy.animations = layer.animations.iter().map(fresh_animation_ids).collect();
                copy
            })
            .collect();
    }

    let mut next = document.clone();
    next.scenes.push(scene);
    let validated = parse_doc(&next)?;
    Ok(DuplicateSceneResult {
        document: validated,
        scene_id: new_id,
    })
}

// ---------------------------------------------------------------------------
// Layer duplication (`engine/duplicate.js`)
// ---------------------------------------------------------------------------

/// Default canvas offset (pixels right and down) for a duplicated layer.
pub const DUPLICATE_OFFSET: f64 = 24.0;
pub const MAX_COPIES: usize = 50;

/// Produce `"<name> copy"`, capped to 256 characters.
pub fn copy_name(name: &str) -> String {
    const SUFFIX: &str = " copy";
    const MAX_LEN: usize = 256;
    let prefix: String = name.chars().take(MAX_LEN - SUFFIX.len()).collect();
    format!("{prefix}{SUFFIX}")
}

/// Result of `duplicate_selection`.
#[derive(Debug, Clone)]
pub struct DuplicateSelectionResult {
    pub document: Document,
    pub root_ids: Vec<String>,
    pub copy_ids: Vec<String>,
    pub original_of: HashMap<String, String>,
}

/// Duplicate selected layers in place + offset (`engine/duplicate.js duplicateSelection`).
#[allow(clippy::too_many_arguments)]
pub fn duplicate_selection(
    document: &Document,
    scene_id: &str,
    layer_ids: &[String],
    dx: f64,
    dy: f64,
    chosen_ids: Option<&HashMap<String, String>>,
    custom_names: Option<&HashMap<String, String>>,
    name_fn: Option<&dyn Fn(&str) -> String>,
) -> Result<DuplicateSelectionResult, OpsError> {
    let dup = duplicate_layers(document, scene_id, layer_ids, chosen_ids)?;
    let original_of: HashMap<String, String> = dup
        .id_map
        .iter()
        .map(|(orig, copy)| (copy.clone(), orig.clone()))
        .collect();
    let copy_set: HashSet<String> = dup.id_map.values().cloned().collect();
    let root_set: HashSet<String> = dup.root_ids.iter().cloned().collect();

    let mut next = dup.document;
    let scene_idx = next
        .scenes
        .iter()
        .position(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;
    let snapshot_layers = next.scenes[scene_idx].layers.clone();

    let mut moves: HashMap<String, Layer> = HashMap::new();
    for layer in &snapshot_layers {
        if !root_set.contains(&layer.id) {
            continue;
        }
        let moved = move_layer_by_world_delta(layer, &snapshot_layers, dx, dy).map_err(|_| {
            OpsError::Operation(format!(
                "Can't duplicate {}: its copy would be outside the supported position range.",
                label(layer)
            ))
        })?;
        if let Some(m) = moved {
            moves.insert(layer.id.clone(), m);
        }
    }

    for layer in &mut next.scenes[scene_idx].layers {
        if !copy_set.contains(&layer.id) {
            continue;
        }
        if let Some(m) = moves.get(&layer.id) {
            layer.x = m.x;
            layer.y = m.y;
            layer.animations = m.animations.clone();
        }
        if let Some(orig) = original_of.get(&layer.id)
            && let Some(custom) = custom_names.and_then(|m| m.get(orig))
        {
            layer.name = custom.clone();
            continue;
        }
        layer.name = match name_fn {
            Some(f) => f(&layer.name),
            None => copy_name(&layer.name),
        };
    }

    Ok(DuplicateSelectionResult {
        document: next,
        root_ids: dup.root_ids,
        copy_ids: copy_set.into_iter().collect(),
        original_of,
    })
}

/// Compute copy offsets `[(dx, dy); count]` for plain, line, grid, or radial layouts.
#[allow(clippy::too_many_arguments)]
pub fn copy_offsets(
    count: usize,
    layout: Option<&str>,
    offset: f64,
    spacing: Option<(f64, f64)>,
    columns: Option<usize>,
    radius: Option<f64>,
    box_w: f64,
    box_h: f64,
) -> Result<Vec<(f64, f64)>, OpsError> {
    let gap = DUPLICATE_OFFSET;
    match layout {
        None => Ok((1..=count)
            .map(|n| (round3(n as f64 * offset), round3(n as f64 * offset)))
            .collect()),
        Some("line") => {
            let (sx, sy) = spacing.unwrap_or((box_w + gap, 0.0));
            Ok((1..=count)
                .map(|n| (round3(n as f64 * sx), round3(n as f64 * sy)))
                .collect())
        }
        Some("grid") => {
            let (sx, sy) = spacing.unwrap_or((box_w + gap, box_h + gap));
            let across = columns.unwrap_or_else(|| ((count + 1) as f64).sqrt().ceil() as usize);
            if !(1..=MAX_COPIES + 1).contains(&across) {
                return Err(OpsError::Operation(format!(
                    "columns must be a whole number from 1 to {}.",
                    MAX_COPIES + 1
                )));
            }
            Ok((1..=count)
                .map(|n| {
                    (
                        round3((n % across) as f64 * sx),
                        round3((n / across) as f64 * sy),
                    )
                })
                .collect())
        }
        Some("radial") => {
            let places = (count + 1) as f64;
            let ring = radius.unwrap_or_else(|| {
                (places * box_w.max(box_h) * 1.5 / (2.0 * std::f64::consts::PI))
                    .round()
                    .max(50.0)
            });
            if !ring.is_finite() || ring <= 0.0 {
                return Err(OpsError::Operation(
                    "radius must be a number of pixels above 0.".to_string(),
                ));
            }
            Ok((1..=count)
                .map(|n| {
                    let angle = -std::f64::consts::FRAC_PI_2
                        + (n as f64 * 2.0 * std::f64::consts::PI) / places;
                    (
                        round3(ring * angle.cos()),
                        round3(ring + ring * angle.sin()),
                    )
                })
                .collect())
        }
        Some(_) => Err(OpsError::Operation(
            "layout must be one of line, grid, radial.".to_string(),
        )),
    }
}

/// Earliest time a selection shows (`engine/duplicate.js selectionStart`).
pub fn selection_start(layers: &[&Layer]) -> Option<f64> {
    let mut shown = Vec::new();
    for layer in layers {
        if let Ok(flat) = flatten_animations(&layer.animations, false) {
            for anim in flat {
                if let Animation::Show(v) = anim
                    && !v.extra.contains_key("keeps")
                    && v.start.is_finite()
                {
                    shown.push(v.start);
                }
            }
        }
    }
    if !shown.is_empty() {
        return shown.into_iter().reduce(f64::min);
    }
    let mut times = Vec::new();
    for layer in layers {
        if let Ok(flat) = flatten_animations(&layer.animations, false) {
            for anim in flat {
                let s = anim.start();
                if s.is_finite() && !matches!(anim, Animation::Effect(_) | Animation::Hide(_)) {
                    times.push(s);
                }
            }
        }
        if has_media_play(layer) {
            times.push(layer.media_start);
        }
        if layer.layer_type == LayerType::Component
            && let Some(cs) = layer.component_start
            && cs.is_finite()
        {
            times.push(cs);
        }
    }
    times.into_iter().reduce(f64::min)
}

/// What a copy at a chosen time did with each animation (`delayLayers` report): moved with its
/// Show, kept whole-scene, left on the original (a recorded move's), or cut at the scene's end.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct DelayReport {
    pub moved: Vec<String>,
    pub whole: Vec<String>,
    pub left: Vec<String>,
    pub cut: Vec<String>,
}

fn add_once(list: &mut Vec<String>, item: String) {
    if !list.contains(&item) {
        list.push(item);
    }
}

impl DelayReport {
    fn merge(&mut self, other: DelayReport) {
        for (into, from) in [
            (&mut self.moved, other.moved),
            (&mut self.whole, other.whole),
            (&mut self.left, other.left),
            (&mut self.cut, other.cut),
        ] {
            for item in from {
                add_once(into, item);
            }
        }
    }
}

/// How `delay_layers_with` treats animations. With `timed` (a copy at a chosen time) whole-scene
/// animations stay whole, a recorded move's animations stay on the original unless `with_moves`,
/// and an animation pushed past the scene's end is dropped or cut. `originals` maps a copy's id
/// to its original's animations, in the same order (a copy's animation ids are fresh).
#[derive(Debug, Clone, Default)]
pub struct DelayOptions<'a> {
    pub timed: bool,
    pub with_moves: bool,
    pub originals: Option<&'a HashMap<String, Vec<Animation>>>,
}

/// An animation that starts within this of 0 and ends within this of the scene's end is whole-scene.
const WHOLE_EDGE: f64 = 0.05;

fn animation_duration(animation: &Animation) -> Option<f64> {
    match animation {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => Some(t.duration),
        Animation::Counter(c) => Some(c.duration),
        Animation::Effect(e) => Some(e.duration),
        _ => None,
    }
}

fn set_animation_start(animation: &mut Animation, start: f64) {
    match animation {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t.start = start,
        Animation::Hide(v) | Animation::Show(v) => v.start = start,
        Animation::ChangeText(t) => t.start = start,
        Animation::Counter(c) => c.start = start,
        Animation::Composed(c) => c.start = start,
        Animation::Effect(e) => e.start = start,
    }
}

fn set_animation_duration(animation: &mut Animation, duration: f64) {
    match animation {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t.duration = duration,
        Animation::Counter(c) => c.duration = duration,
        Animation::Effect(e) => e.duration = duration,
        _ => {}
    }
}

fn is_point(animation: &Animation) -> bool {
    matches!(animation, Animation::Hide(_) | Animation::Show(_))
}

fn spans_scene(animation: &Animation, end: f64) -> bool {
    let start = animation.start();
    animation_duration(animation).is_some_and(|duration| {
        start.is_finite()
            && duration.is_finite()
            && start <= WHOLE_EDGE
            && start + duration >= end - WHOLE_EDGE
    })
}

/// The animations a recorded move (scene.moves) put on a layer carry the move's id in front of
/// theirs ("impact-accent.impact-flash-up"). Its Hide and Show points stay: they say when it shows.
fn from_move(animation: &Animation, move_ids: &[String]) -> bool {
    !is_point(animation)
        && move_ids
            .iter()
            .any(|id| animation.id().starts_with(&format!("{id}.")))
}

fn animation_label(animation: &Animation) -> String {
    if !animation.name().is_empty() {
        return animation.name().to_string();
    }
    match animation {
        Animation::Effect(e) if !e.effect.is_empty() => e.effect.clone(),
        other => other.kind_str().to_string(),
    }
}

/// Shift every time field of `ids` in `scene_id` by `delay` seconds (`engine/duplicate.js delayLayers`).
pub fn delay_layers(
    document: &Document,
    scene_id: &str,
    ids: &HashSet<String>,
    delay: f64,
) -> Document {
    delay_layers_with(document, scene_id, ids, delay, &DelayOptions::default()).0
}

/// `delay_layers` with the timed-copy sorting and its report (see `DelayOptions`).
pub fn delay_layers_with(
    document: &Document,
    scene_id: &str,
    ids: &HashSet<String>,
    delay: f64,
    options: &DelayOptions,
) -> (Document, DelayReport) {
    let mut next = document.clone();
    let mut report = DelayReport::default();
    let Some(scene) = next.scenes.iter_mut().find(|s| s.id == scene_id) else {
        return (next, report);
    };
    let end = scene.duration;
    let move_ids: Vec<String> = scene
        .moves
        .iter()
        .flatten()
        .map(|entry| entry.id.clone())
        .collect();
    let later = |animation: &Animation| {
        let mut copy = animation.clone();
        let start = round3((animation.start() + delay).max(0.0));
        set_animation_start(
            &mut copy,
            if is_point(animation) {
                start.min(end)
            } else {
                start
            },
        );
        copy
    };
    for layer in &mut scene.layers {
        if !ids.contains(&layer.id) {
            continue;
        }
        let mut placed = Vec::with_capacity(layer.animations.len());
        for (index, animation) in layer.animations.iter().enumerate() {
            if !options.timed {
                placed.push(later(animation));
                continue;
            }
            let label = animation_label(animation);
            let original = options
                .originals
                .and_then(|map| map.get(&layer.id))
                .and_then(|list| list.get(index))
                .unwrap_or(animation);
            if !options.with_moves && from_move(original, &move_ids) {
                add_once(&mut report.left, label);
                continue;
            }
            if spans_scene(animation, end) {
                add_once(&mut report.whole, label.clone());
                let full = animation_duration(animation).unwrap_or(0.0);
                let duration = round3(full.min(end - animation.start()));
                let mut kept = animation.clone();
                if duration < full {
                    add_once(&mut report.cut, format!("{label} to {end} s"));
                    set_animation_duration(&mut kept, duration);
                }
                placed.push(kept);
                continue;
            }
            let mut moved = later(animation);
            let point = is_point(animation);
            if !point && moved.start() >= end {
                add_once(
                    &mut report.cut,
                    format!(
                        "{label} dropped (it would start at {} s, past the end)",
                        moved.start()
                    ),
                );
                continue;
            }
            add_once(&mut report.moved, label.clone());
            if point && animation.start() + delay > end + 1e-6 {
                add_once(&mut report.cut, format!("{label} to {end} s"));
            }
            if !point
                && let Some(duration) = animation_duration(&moved)
                && duration.is_finite()
                && moved.start() + duration > end
            {
                add_once(&mut report.cut, format!("{label} to {end} s"));
                let cut = round3(end - moved.start()).max(0.001);
                set_animation_duration(&mut moved, cut);
            }
            placed.push(moved);
        }
        layer.animations = placed;
        if has_media_play(layer) {
            layer.media_start = round3((layer.media_start + delay).max(0.0));
        }
        if layer.layer_type == LayerType::Component
            && let Some(cs) = layer.component_start
        {
            layer.component_start = Some(round3((cs + delay).max(0.0)));
        }
        for w in &mut layer.playback_windows {
            w.start = round3((w.start + delay).max(0.0));
            w.end = round3((w.end + delay).max(0.0));
        }
    }
    (next, report)
}

/// The fields of `duplicate_repeated` (`duplicate_layers` with count, layout, stagger or at).
/// `None` is a field the agent did not give.
#[derive(Debug, Clone, Default)]
pub struct RepeatOptions {
    pub count: Option<usize>,
    pub layout: Option<String>,
    pub offset: Option<f64>,
    pub spacing: Option<(f64, f64)>,
    pub columns: Option<usize>,
    pub radius: Option<f64>,
    pub stagger: Option<f64>,
    /// One time in seconds per copy: copy n shows at `at[n-1]`.
    pub at: Option<Vec<f64>>,
    pub with_moves: Option<bool>,
    /// `{field: [first, last]}` or `{field: [one value per place]}`, with `at`.
    pub vary: Option<Map<String, Value>>,
    /// The id and name chosen for copy n (`copies[n-1]`), each keyed by the original's id, so
    /// later ops of the same edit can name the copies (`duplicate.js` options.copies).
    pub copies: Vec<ChosenCopy>,
}

/// One copy's chosen ids and names, keyed by the original layer's id.
#[derive(Debug, Clone, Default)]
pub struct ChosenCopy {
    pub ids: HashMap<String, String>,
    pub names: HashMap<String, String>,
}

/// What `duplicate_repeated` made. `first` and `report` are set with `at`: the time the
/// original shows and what each copy did with its animations.
#[derive(Debug, Clone)]
pub struct RepeatResult {
    pub document: Document,
    pub copy_ids: Vec<String>,
    pub root_ids: Vec<String>,
    pub first: Option<f64>,
    pub report: Option<DelayReport>,
}

/// Why withMoves was refused (`duplicate_layers {withMoves}` without at, or not true/false).
pub const WITH_MOVES_RULE: &str = "withMoves is true or false and goes with at: it copies the animations that recorded moves put on the original (a flash) to the copies at their times.";
const MAX_STAGGER: f64 = 10.0;

/// Repeated duplication in line/grid/radial layout with optional stagger, or one copy per time
/// with `at` and a value per place with `vary` (`engine/duplicate.js duplicateRepeated`). Copy n is
/// named "<name> k" with the n-th number from 2 no layer in the scene has, when count or at is
/// given; otherwise "<name> copy".
pub fn duplicate_repeated(
    document: &Document,
    scene_id: &str,
    layer_ids: &[String],
    options: &RepeatOptions,
    fonts: Option<&FontRegistry>,
) -> Result<RepeatResult, OpsError> {
    let refuse = |message: String| OpsError::Operation(message);
    let at = options.at.as_deref();
    let count = options.count.unwrap_or(at.map_or(1, <[f64]>::len));
    if !(1..=MAX_COPIES).contains(&count) {
        return Err(refuse(format!(
            "count must be a whole number from 1 to {MAX_COPIES}."
        )));
    }
    if options.with_moves.is_some() && at.is_none() {
        return Err(refuse(WITH_MOVES_RULE.to_string()));
    }
    if options.vary.is_some() && at.is_none() {
        return Err(refuse(
            "vary works with at: give the times of the copies.".to_string(),
        ));
    }
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| refuse(format!("Scene {scene_id} was not found.")))?;
    let timed = match at {
        Some(at) => Some(copy_times(scene, layer_ids, at, count, options)?),
        None => None,
    };
    let layout = options.layout.as_deref();
    // Copies at chosen times sit in place unless an offset or a layout is given.
    let offset = options.offset.unwrap_or(if timed.is_some() {
        0.0
    } else {
        DUPLICATE_OFFSET
    });
    let stagger = options.stagger.unwrap_or(0.0);
    if !stagger.is_finite() || !(0.0..=MAX_STAGGER).contains(&stagger) {
        return Err(refuse(format!(
            "stagger must be seconds from 0 to {MAX_STAGGER} between copies."
        )));
    }
    if let Some(name) = layout
        && !["line", "grid", "radial"].contains(&name)
    {
        return Err(refuse(
            "layout must be one of line, grid, radial.".to_string(),
        ));
    }
    // Nothing is dropped unseen: a field the layout does not use is refused.
    let field_layouts: [(&str, bool, &[Option<&str>]); 4] = [
        ("offset", options.offset.is_some(), &[None]),
        (
            "spacing",
            options.spacing.is_some(),
            &[Some("line"), Some("grid")],
        ),
        ("columns", options.columns.is_some(), &[Some("grid")]),
        ("radius", options.radius.is_some(), &[Some("radial")]),
    ];
    for (field, given, layouts) in field_layouts {
        if !given || layouts.contains(&layout) {
            continue;
        }
        let uses: Vec<String> = layouts
            .iter()
            .map(|item| match item {
                None => "no layout".to_string(),
                Some(name) => format!("layout \"{name}\""),
            })
            .collect();
        let tail = layout.map_or(String::new(), |name| format!(", not \"{name}\""));
        return Err(refuse(format!(
            "{field} works only with {}{tail}.",
            uses.join(" or ")
        )));
    }
    let needs_box = match layout {
        Some("radial") => options.radius.is_none(),
        Some(_) => options.spacing.is_none(),
        None => false,
    };
    let (bw, bh) = if needs_box {
        let targets = transform_targets(&scene.layers, layer_ids);
        let b =
            selection_box(&targets, &scene.layers, &document.scenes, fonts).ok_or_else(|| {
                refuse(format!(
                    "The layers have no measurable box: give {}.",
                    if layout == Some("radial") {
                        "radius"
                    } else {
                        "spacing"
                    }
                ))
            })?;
        (b.width, b.height)
    } else {
        (0.0, 0.0)
    };
    let offsets = copy_offsets(
        count,
        layout,
        offset,
        options.spacing,
        options.columns,
        options.radius,
        bw,
        bh,
    )?;
    // Numbered names only when count or at is given, so a plain duplicate stays "<name> copy".
    // Copy n takes the n-th number from 2 that no layer in the scene has yet, so names stay unique.
    let numbered = options.count.is_some() || at.is_some();
    let taken: HashSet<&str> = scene.layers.iter().map(|l| l.name.as_str()).collect();
    let free: std::cell::RefCell<HashMap<String, Vec<usize>>> = Default::default();
    let numbers_for = |base: &str| -> Vec<usize> {
        free.borrow_mut()
            .entry(base.to_string())
            .or_insert_with(|| {
                (2..)
                    .filter(|k| !taken.contains(format!("{base} {k}").as_str()))
                    .take(count)
                    .collect()
            })
            .clone()
    };
    // Each copy lands right after its original, so the last copy is made first: the list then
    // reads "<name>, <name> 2, <name> 3".
    let mut next = document.clone();
    let mut copies: Vec<Vec<String>> = Vec::with_capacity(count);
    let mut roots: Vec<Vec<String>> = Vec::with_capacity(count);
    let mut report: Option<DelayReport> = timed.as_ref().map(|_| DelayReport::default());
    for n in (1..=count).rev() {
        let (dx, dy) = offsets[n - 1];
        let name_copy = |name: &str| {
            if !numbered {
                return copy_name(name);
            }
            let base: String = name.chars().take(240).collect();
            format!("{base} {}", numbers_for(&base)[n - 1])
        };
        let chosen = options.copies.get(n - 1);
        let res = duplicate_selection(
            &next,
            scene_id,
            layer_ids,
            dx,
            dy,
            chosen.map(|c| &c.ids),
            chosen.map(|c| &c.names),
            Some(&name_copy),
        )?;
        let delay = match &timed {
            Some((first, at)) => round3(at[n - 1] - first),
            None => round3(n as f64 * stagger),
        };
        let copy_set: HashSet<String> = res.copy_ids.iter().cloned().collect();
        next = if timed.is_some() || delay != 0.0 {
            let before: HashMap<&str, &Layer> = next
                .scenes
                .iter()
                .find(|s| s.id == scene_id)
                .map(|s| s.layers.iter().map(|l| (l.id.as_str(), l)).collect())
                .unwrap_or_default();
            let originals: HashMap<String, Vec<Animation>> = res
                .copy_ids
                .iter()
                .filter_map(|copy| {
                    let original = before.get(res.original_of.get(copy)?.as_str())?;
                    Some((copy.clone(), original.animations.clone()))
                })
                .collect();
            let (placed, made) = delay_layers_with(
                &res.document,
                scene_id,
                &copy_set,
                delay,
                &DelayOptions {
                    timed: timed.is_some(),
                    with_moves: options.with_moves == Some(true),
                    originals: Some(&originals),
                },
            );
            // Every copy's sorting counts: a late copy may be cut at the scene's end while an early one is not.
            if let Some(report) = report.as_mut() {
                report.merge(made);
            }
            placed
        } else {
            res.document
        };
        copies.insert(0, res.copy_ids);
        roots.insert(0, res.root_ids);
    }
    if let (Some(vary), Some((first, at))) = (&options.vary, &timed) {
        let mut places = vec![top_selected(&scene.layers, layer_ids)];
        places.extend(roots.iter().cloned());
        let mut times = vec![*first];
        times.extend(at.iter().copied());
        next = vary_places(&next, scene_id, &places, &times, vary)?;
        next = parse_doc(&next)?;
    }
    Ok(RepeatResult {
        document: next,
        copy_ids: copies.into_iter().flatten().collect(),
        root_ids: roots.into_iter().flatten().collect(),
        first: timed.as_ref().map(|(first, _)| *first),
        report,
    })
}

// ---- at: copies at chosen times ------------------------------------------------------------

/// The selected layers and everything inside them.
fn subtree_of<'a>(layers: &'a [Layer], layer_ids: &[String]) -> Vec<&'a Layer> {
    let mut ids: HashSet<&str> = layer_ids.iter().map(String::as_str).collect();
    let mut grew = true;
    while grew {
        grew = false;
        for layer in layers {
            if layer
                .parent_id
                .as_deref()
                .is_some_and(|parent| ids.contains(parent))
                && ids.insert(layer.id.as_str())
            {
                grew = true;
            }
        }
    }
    layers
        .iter()
        .filter(|l| ids.contains(l.id.as_str()))
        .collect()
}

/// The selected layers that no other selected layer holds (the roots the copies are made of).
fn top_selected(layers: &[Layer], layer_ids: &[String]) -> Vec<String> {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let chosen: HashSet<&str> = layer_ids.iter().map(String::as_str).collect();
    let held = |layer: &Layer| {
        let mut up = layer.parent_id.as_deref().and_then(|p| by_id.get(p));
        while let Some(group) = up {
            if chosen.contains(group.id.as_str()) {
                return true;
            }
            up = group.parent_id.as_deref().and_then(|p| by_id.get(p));
        }
        false
    };
    layer_ids
        .iter()
        .filter(|id| by_id.get(id.as_str()).is_some_and(|layer| !held(layer)))
        .cloned()
        .collect()
}

/// The time the selection shows and the copies' times (`copyTimes`), after checking them.
fn copy_times(
    scene: &Scene,
    layer_ids: &[String],
    at: &[f64],
    count: usize,
    options: &RepeatOptions,
) -> Result<(f64, Vec<f64>), OpsError> {
    let refuse = |message: String| OpsError::Operation(message);
    if at.is_empty()
        || at.len() > MAX_COPIES
        || !at.iter().all(|time| time.is_finite() && *time >= 0.0)
    {
        return Err(refuse(format!(
            "at must list 1 to {MAX_COPIES} times in seconds (or cues), one per copy."
        )));
    }
    // A copy placed after the end would never be seen.
    if let Some(past) = at.iter().find(|time| **time >= scene.duration) {
        return Err(refuse(format!(
            "at {past} s is past the scene's end ({} s): give a time inside the scene, or make the scene longer first.",
            scene.duration
        )));
    }
    if let Some(wanted) = options.count
        && wanted != at.len()
    {
        return Err(refuse(format!(
            "at lists {} time{}, count says {wanted}: drop count or make them match.",
            at.len(),
            if at.len() == 1 { "" } else { "s" }
        )));
    }
    if options.stagger.is_some() {
        return Err(refuse("at and stagger are two timings: give at (a time per copy) or stagger (seconds between copies), not both.".to_string()));
    }
    let layers = subtree_of(&scene.layers, layer_ids);
    if let Some(moved) = layers.iter().find(|l| l.move_ref.is_some()) {
        let name = moved.move_ref.as_ref().map_or("", |m| m.name.as_str());
        return Err(refuse(format!(
            "{} was made by move {name}: a move rebuilds its own parts, so send {{op:\"move\", name:\"{name}\", at}} again for each place.",
            label(moved)
        )));
    }
    let Some(first) = selection_start(&layers) else {
        let named = layers
            .iter()
            .find(|l| layer_ids.contains(&l.id))
            .or(layers.first());
        let shown = named.map_or_else(String::new, |l| label(l));
        return Err(refuse(format!(
            "give {shown} a Show, an animation or a play time first, so its copies have a time to move."
        )));
    };
    Ok((first, at[..count.min(at.len())].to_vec()))
}

// ---- vary: one value per place -------------------------------------------------------------

/// Fields vary leaves alone: what makes a layer itself, its place in the tree and its timing.
const FIXED_FIELDS: &[&str] = &[
    "id",
    "type",
    "name",
    "parentId",
    "animations",
    "move",
    "recipe",
    "componentSceneId",
    "mediaStart",
    "componentStart",
    "playbackWindows",
];

fn is_hex(value: &Value) -> Option<&str> {
    let text = value.as_str()?;
    (text.len() == 7 && text.starts_with('#') && text[1..].chars().all(|c| c.is_ascii_hexdigit()))
        .then_some(text)
}

fn mix_hex(a: &str, b: &str, t: f64) -> String {
    let channel =
        |hex: &str, at: usize| u8::from_str_radix(&hex[at..at + 2], 16).unwrap_or(0) as f64;
    let mixed: Vec<String> = [1, 3, 5]
        .iter()
        .map(|&at| {
            let value = channel(a, at) + (channel(b, at) - channel(a, at)) * t;
            format!("{:02x}", value.round() as u8)
        })
        .collect();
    format!("#{}", mixed.concat())
}

/// A stepped number as JSON: a whole number stays whole, so integer fields still take it.
fn number_value(value: f64) -> Value {
    if value.fract() == 0.0 && value.abs() < 9.0e15 {
        Value::from(value as i64)
    } else {
        Value::from(value)
    }
}

/// The values of one vary key for `places` places in time order (`varyValues`): two numbers step
/// evenly (rounded to 3 decimals), two #rrggbb colors step evenly in RGB, and a list of exactly
/// `places` values gives one per place.
pub fn vary_values(key: &str, values: &Value, places: usize) -> Result<Vec<Value>, OpsError> {
    let Some(list) = values.as_array() else {
        return Err(OpsError::Operation(format!(
            "vary.{key} must be a list: [first, last] or one value per place ({places})."
        )));
    };
    if list.len() == places {
        return Ok(list.clone());
    }
    if list.len() == 2 && places > 1 {
        let step = |i: usize| i as f64 / (places - 1) as f64;
        if let (Some(a), Some(b)) = (list[0].as_f64(), list[1].as_f64())
            && a.is_finite()
            && b.is_finite()
        {
            return Ok((0..places)
                .map(|i| number_value(round3(a + (b - a) * step(i))))
                .collect());
        }
        if let (Some(a), Some(b)) = (is_hex(&list[0]), is_hex(&list[1])) {
            return Ok((0..places)
                .map(|i| Value::from(mix_hex(a, b, step(i))))
                .collect());
        }
    }
    Err(OpsError::Operation(format!(
        "vary.{key} needs 2 numbers or 2 #rrggbb colors (first to last), or {places} values, one per place (the original and {} cop{}).",
        places.saturating_sub(1),
        if places == 2 { "y" } else { "ies" }
    )))
}

/// An animation's from and to values moved the way its layer's rest values moved.
fn rebase_animation(
    animation: &Animation,
    source: &BTreeMap<String, f64>,
    target: &BTreeMap<String, f64>,
) -> Animation {
    match animation {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            let mut next = t.clone();
            next.from = rebase_values(&t.from, source, target);
            next.to = rebase_values(&t.to, source, target);
            match animation {
                Animation::In(_) => Animation::In(next),
                Animation::Out(_) => Animation::Out(next),
                _ => Animation::Custom(next),
            }
        }
        other => other.clone(),
    }
}

/// Sets each place's value on its root layers (`varyPlaces`). `roots_by_place[0]` is the original;
/// places run in time order, so the original takes the first value only when it shows first. A
/// key that rebase_values moves (scale, opacity, x, y, rotation, ...) takes the layer's animations
/// along, so a grow ends at the copy's own scale.
fn vary_places(
    document: &Document,
    scene_id: &str,
    roots_by_place: &[Vec<String>],
    times: &[f64],
    vary: &Map<String, Value>,
) -> Result<Document, OpsError> {
    let refuse = |message: String| OpsError::Operation(message);
    if vary.is_empty() {
        return Err(refuse(
            "vary is {field: [first, last]} or {field: [one value per place]}.".to_string(),
        ));
    }
    let mut order: Vec<usize> = (0..times.len()).collect();
    order.sort_by(|a, b| times[*a].total_cmp(&times[*b]).then(a.cmp(b)));
    let mut rank = vec![0; times.len()];
    for (position, place) in order.iter().enumerate() {
        rank[*place] = position;
    }
    let mut lists = Vec::with_capacity(vary.len());
    for (key, values) in vary {
        if FIXED_FIELDS.contains(&key.as_str()) {
            return Err(refuse(format!("vary cannot change {key}.")));
        }
        lists.push((key, vary_values(key, values, times.len())?));
    }
    let place_of: HashMap<&str, usize> = roots_by_place
        .iter()
        .enumerate()
        .flat_map(|(place, ids)| ids.iter().map(move |id| (id.as_str(), place)))
        .collect();
    let mut next = document.clone();
    let Some(scene) = next.scenes.iter_mut().find(|s| s.id == scene_id) else {
        return Ok(next);
    };
    for layer in &mut scene.layers {
        let Some(&place) = place_of.get(layer.id.as_str()) else {
            continue;
        };
        let mut raw = serde_json::to_value(&*layer)
            .map_err(|e| refuse(format!("Failed to serialize layer: {e}")))?;
        let Some(fields) = raw.as_object_mut() else {
            continue;
        };
        let mut source = BTreeMap::new();
        let mut target = BTreeMap::new();
        for (key, list) in &lists {
            let value = list[rank[place]].clone();
            if let (Some(was), Some(now)) =
                (fields.get(*key).and_then(Value::as_f64), value.as_f64())
            {
                source.insert((*key).clone(), was);
                target.insert((*key).clone(), now);
            }
            fields.insert((*key).clone(), value);
        }
        let mut changed: Layer = serde_json::from_value(raw).map_err(|e| {
            refuse(format!(
                "vary gives {} a value it cannot take: {e}",
                label(layer)
            ))
        })?;
        // A key that only lands in the unknown-fields bag is not a layer field: say so.
        if let Some((key, _)) = lists
            .iter()
            .find(|(key, _)| changed.extra.contains_key(*key) && !layer.extra.contains_key(*key))
        {
            return Err(refuse(format!(
                "vary cannot change {key}: layers have no field by that name."
            )));
        }
        changed.animations = map_animation_tree(&changed.animations, &|animation| {
            rebase_animation(animation, &source, &target)
        });
        *layer = changed;
    }
    Ok(next)
}

// ---- copies hidden under full-frame footage (`backend/agent/silent-receipts.mjs`) ----------

/// GUESS: a clip over 90% of the frame hides what is under it.
const FULL_SHARE: f64 = 0.9;

fn coverable(layer: &Layer) -> bool {
    matches!(
        layer.layer_type,
        LayerType::Text
            | LayerType::Rectangle
            | LayerType::Ellipse
            | LayerType::Path
            | LayerType::Star
            | LayerType::Image
    )
}

/// When a layer is on screen: the whole scene unless a Show starts later or a Hide earlier.
fn window_of(layer: &Layer, scene: &Scene) -> (f64, f64) {
    let show = layer
        .animations
        .iter()
        .find(|a| matches!(a, Animation::Show(_)));
    let hide = layer
        .animations
        .iter()
        .find(|a| matches!(a, Animation::Hide(_)));
    (
        show.map_or(0.0, Animation::start),
        hide.map_or(scene.duration, Animation::start),
    )
}

fn full_frame(layer: &Layer, scene: &Scene) -> bool {
    // A clip blended (screen, multiply, ...) mixes with what is under it instead of hiding it.
    if !matches!(layer.layer_type, LayerType::Video | LayerType::Image)
        || layer.parent_id.is_some()
        || !layer.visible
        || layer.opacity < 0.98
        || !(layer.blend_mode.is_empty() || layer.blend_mode == "normal")
    {
        return false;
    }
    let width = (layer.width * layer.scale_x).abs();
    let height = (layer.height * layer.scale_y).abs();
    let across = ((layer.x + width).min(scene.width) - layer.x.max(0.0)).max(0.0);
    let down = ((layer.y + height).min(scene.height) - layer.y.max(0.0)).max(0.0);
    across * down >= FULL_SHARE * scene.width * scene.height
}

/// What is left of `window` after the `taken` windows are taken away.
fn uncovered(window: (f64, f64), taken: &[(f64, f64)]) -> Vec<(f64, f64)> {
    let mut rest = vec![window];
    for &(from, to) in taken {
        rest = rest
            .into_iter()
            .flat_map(|(start, end)| {
                if from >= end || to <= start {
                    vec![(start, end)]
                } else {
                    [(start, end.min(from)), (start.max(to), end)]
                        .into_iter()
                        .filter(|(a, b)| b - a > 1e-6)
                        .collect()
                }
            })
            .collect();
    }
    rest
}

fn round2(value: f64) -> f64 {
    (value * 100.0).round() / 100.0
}

/// Copies made at chosen times sit right above their original, so a full-frame layer above the
/// original can hide a copy for its whole span (`raiseHiddenCopies`). Each such copy (`root_ids`,
/// top-level layers) moves above the topmost full-frame layer that covers it, unless that would
/// cover words or graphics the copy does not cover now, or a mask is next to it (then it stays and
/// the note gives the move_layers call). Returns the document and the notes.
pub fn raise_hidden_copies(
    document: Document,
    scene_id: &str,
    root_ids: &[String],
) -> (Document, Vec<String>) {
    let mut notes = Vec::new();
    let Some(index) = document.scenes.iter().position(|s| s.id == scene_id) else {
        return (document, notes);
    };
    let scene = &document.scenes[index];
    let mut layers = scene.layers.clone();
    let opaque = |layer: &Layer| {
        full_frame(layer, scene) && !layer.extra.contains_key("cutoutOf") && !layer.is_mask
    };
    let overlaps = |one: &Layer, other: &Layer| {
        let (a, b) = window_of(one, scene);
        let (c, d) = window_of(other, scene);
        a < d && c < b
    };
    let names = |list: &[&Layer]| {
        let shown: Vec<String> = list
            .iter()
            .take(3)
            .map(|l| format!("\"{}\"", l.name))
            .collect();
        let more = if list.len() > 3 {
            format!(" and {} more", list.len() - 3)
        } else {
            String::new()
        };
        format!("{}{more}", shown.join(", "))
    };
    let mut moved = false;
    for id in root_ids {
        let Some(at) = layers.iter().position(|l| &l.id == id) else {
            continue;
        };
        let copy = layers[at].clone();
        if copy.parent_id.is_some() || copy.is_mask {
            continue;
        }
        let window = window_of(&copy, scene);
        if window.1 <= window.0 {
            continue;
        }
        let above: Vec<usize> = (at + 1..layers.len())
            .filter(|&i| {
                layers[i].parent_id.is_none() && opaque(&layers[i]) && overlaps(&layers[i], &copy)
            })
            .collect();
        let windows: Vec<(f64, f64)> = above
            .iter()
            .map(|&i| window_of(&layers[i], scene))
            .collect();
        let Some(&top) = above.last() else {
            continue;
        };
        if !uncovered(window, &windows).is_empty() {
            continue;
        }
        // Words and graphics between the copy and that layer that show in the copy's span: the copy would cover them.
        let lettering: Vec<&Layer> = (at + 1..top)
            .filter(|&i| {
                let layer = &layers[i];
                if layer.parent_id.is_some()
                    || !layer.visible
                    || layer.opacity <= 0.0
                    || !coverable(layer)
                    || opaque(layer)
                {
                    return false;
                }
                let own = window_of(layer, scene);
                let inside = (own.0.max(window.0), own.1.min(window.1));
                if inside.1 <= inside.0 {
                    return false;
                }
                let over: Vec<(f64, f64)> = (i + 1..layers.len())
                    .filter(|&j| layers[j].parent_id.is_none() && opaque(&layers[j]))
                    .map(|j| window_of(&layers[j], scene))
                    .collect();
                !uncovered(inside, &over).is_empty()
            })
            .map(|i| &layers[i])
            .collect();
        let covers: Vec<&Layer> = above.iter().map(|&i| &layers[i]).collect();
        let range = format!("{}-{} s", round2(window.0), round2(window.1));
        let mask_near = (at + 1..top).any(|i| layers[i].is_mask)
            || layers.get(top + 1).is_some_and(|l| l.is_mask);
        if !lettering.is_empty() || mask_near {
            let why = if lettering.is_empty() {
                " because a mask is next to it".to_string()
            } else {
                format!(" because raising it would cover {}", names(&lettering))
            };
            notes.push(format!(
                "\"{}\" (shows {range}) is under {}, which cover it the whole time, so it does not show. Nothing was reordered{why}. To raise it anyway: move_layers {{layers:[\"{}\"], position:\"above\", referenceId:\"{}\"}}.",
                copy.name,
                names(&covers),
                copy.name,
                layers[top].name
            ));
            continue;
        }
        let covered = names(&covers);
        layers.remove(at);
        layers.insert(top, copy.clone());
        moved = true;
        notes.push(format!(
            "\"{}\" (shows {range}) was under {covered}, which cover it the whole time, so kino placed it above \"{}\" and nothing else was moved.",
            copy.name,
            layers[top - 1].name
        ));
    }
    if !moved {
        return (document, notes);
    }
    let mut next = document;
    next.scenes[index].layers = layers;
    (next, notes)
}

// ---------------------------------------------------------------------------
// Split layer (`engine/splitLayer.js`)
// ---------------------------------------------------------------------------

fn is_plain_visibility(anim: &Animation) -> bool {
    match anim {
        Animation::Hide(v) | Animation::Show(v) => !v.extra.contains_key("keeps"),
        _ => false,
    }
}

fn animation_end(layer: &Layer, anim: &Animation) -> f64 {
    let len = animation_playback_length(layer, anim, None).unwrap_or(match anim {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t.duration,
        Animation::Counter(c) => c.duration,
        Animation::Effect(e) => e.duration,
        _ => 0.0,
    });
    anim.start() + len
}

fn values_at(layer: &Layer, time: f64) -> Option<String> {
    let ctx = EvalContext::default();
    let mut eval = evaluate_layer(layer, time, &ctx).ok()?;
    eval.animations.clear();
    serde_json::to_string(&eval).ok()
}

fn kept_animations(layer: &Layer, drop_candidates: &[usize], times: &[f64]) -> HashSet<usize> {
    let reference: Vec<Option<String>> = times.iter().map(|&t| values_at(layer, t)).collect();
    let mut dropped = HashSet::new();
    for &idx in drop_candidates {
        dropped.insert(idx);
        let mut trial = layer.clone();
        trial.animations = layer
            .animations
            .iter()
            .enumerate()
            .filter(|(i, _)| !dropped.contains(i))
            .map(|(_, a)| a.clone())
            .collect();
        let changed = times
            .iter()
            .enumerate()
            .any(|(ti, &t)| reference[ti].is_none() || values_at(&trial, t) != reference[ti]);
        if changed {
            dropped.remove(&idx);
        }
    }
    dropped
}

fn visible_until(animations: &[Animation], until: f64) -> Vec<Animation> {
    const EPS: f64 = 1e-6;
    let after: Vec<usize> = animations
        .iter()
        .enumerate()
        .filter(|(_, a)| is_plain_visibility(a) && a.start() > until + EPS)
        .map(|(i, _)| i)
        .collect();
    if after.is_empty() {
        return animations.to_vec();
    }
    let shown = visible_by_operations(animations, until);
    let hide_idx = if shown {
        let mut sorted = after.clone();
        sorted.sort_by(|&a, &b| {
            animations[a]
                .start()
                .partial_cmp(&animations[b].start())
                .unwrap_or(std::cmp::Ordering::Equal)
        });
        sorted
            .into_iter()
            .find(|&i| matches!(animations[i], Animation::Hide(_)))
    } else {
        None
    };
    let after_set: HashSet<usize> = after.into_iter().collect();
    animations
        .iter()
        .enumerate()
        .filter_map(|(i, a)| {
            if !after_set.contains(&i) {
                return Some(a.clone());
            }
            if hide_idx == Some(i) {
                let mut copy = a.clone();
                if let Animation::Hide(v) = &mut copy {
                    v.start = round6(until);
                }
                return Some(copy);
            }
            None
        })
        .collect()
}

fn visible_from(animations: &[Animation], from: f64) -> Vec<Animation> {
    const EPS: f64 = 1e-6;
    let mut before: Vec<usize> = animations
        .iter()
        .enumerate()
        .filter(|(_, a)| is_plain_visibility(a) && a.start() < from - EPS)
        .map(|(i, _)| i)
        .collect();
    if before.is_empty() {
        return animations.to_vec();
    }
    before.sort_by(|&a, &b| {
        animations[a]
            .start()
            .partial_cmp(&animations[b].start())
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let last_idx = *before.last().unwrap();
    let before_set: HashSet<usize> = before.into_iter().collect();
    animations
        .iter()
        .enumerate()
        .filter_map(|(i, a)| {
            if !before_set.contains(&i) {
                return Some(a.clone());
            }
            if i == last_idx {
                let mut copy = a.clone();
                match &mut copy {
                    Animation::Hide(v) | Animation::Show(v) => v.start = round6(from),
                    _ => {}
                }
                return Some(copy);
            }
            None
        })
        .collect()
}

/// Result of `split_layer`.
#[derive(Debug, Clone)]
pub struct SplitLayerResult {
    pub document: Document,
    pub copy_id: String,
}

/// Split a video/audio/GIF layer at scene time `at` (optionally skipping to `to`) (`engine/splitLayer.js`).
pub fn split_layer(
    document: &Document,
    scene_id: &str,
    layer_id: &str,
    at: f64,
    to: Option<f64>,
    copy_id_override: Option<&str>,
    copy_name_override: Option<&str>,
) -> Result<SplitLayerResult, OpsError> {
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;
    let layer = scene
        .layers
        .iter()
        .find(|l| l.id == layer_id)
        .ok_or_else(|| OpsError::Operation(format!("Layer {layer_id} was not found.")))?;

    if !has_media_play(layer) {
        let kind = if layer.layer_type == LayerType::Image {
            "still image"
        } else {
            layer.layer_type.as_str()
        };
        return Err(OpsError::Operation(format!(
            "split_layer cuts video, audio and GIF layers with Play; {} is a {kind} layer. Time a still layer with hide and show animations.",
            label(layer)
        )));
    }
    if animates_speed(layer) {
        return Err(OpsError::Operation(format!(
            "split_layer can't cut {}: it has Speed animations. Cut first, then add Speed to a piece.",
            label(layer)
        )));
    }
    let start = layer.media_start;
    let duration = effective_media_duration(layer);
    let end = start + duration;
    let reversed = is_reversed(layer);
    if reversed && !duration.is_finite() {
        return Err(OpsError::Operation(format!(
            "split_layer can't cut {}: a reversed clip needs its mediaSourceDuration.",
            label(layer)
        )));
    }
    let inside =
        |t: f64| t.is_finite() && t >= start + MIN_PLAY_SECONDS && t <= end - MIN_PLAY_SECONDS;
    let range = format!(
        "{} to {}",
        round6(start),
        if end.is_finite() {
            format!("{} s", round6(end))
        } else {
            "the end of the file".to_string()
        }
    );
    if !inside(at) {
        let field = if to.is_none() { "at" } else { "from" };
        return Err(OpsError::Operation(format!(
            "{field} must be a scene time inside {}'s Play, {range}.",
            label(layer)
        )));
    }
    if let Some(t) = to
        && (!inside(t) || t <= at)
    {
        return Err(OpsError::Operation(format!(
            "to must be after from and inside {}'s Play, {range}.",
            label(layer)
        )));
    }

    let chosen_ids = copy_id_override.map(|cid| {
        let mut m = HashMap::new();
        m.insert(layer_id.to_string(), cid.to_string());
        m
    });
    let target_name = copy_name_override
        .map(String::from)
        .unwrap_or_else(|| format!("{} 2", layer.name));
    let copied = duplicate_selection(
        document,
        scene_id,
        &[layer_id.to_string()],
        0.0,
        0.0,
        chosen_ids.as_ref(),
        None,
        Some(&|_| target_name.clone()),
    )?;
    let copy_id = copied.root_ids[0].clone();

    let skip = to.map(|t| t - at).unwrap_or(0.0);
    let cut_source = round6(media_sound_time(layer, at));
    let freeze = layer.media_freeze;
    let first_freeze = match freeze {
        MediaFreeze::First | MediaFreeze::Both => MediaFreeze::First,
        _ => MediaFreeze::None,
    };
    let second_freeze = match freeze {
        MediaFreeze::Last | MediaFreeze::Both => MediaFreeze::Last,
        _ => MediaFreeze::None,
    };
    let rest_length = duration - (at - start) - skip;

    let mut first_layer = layer.clone();
    first_layer.media_duration = round6(at - start);
    first_layer.media_freeze = first_freeze;
    if reversed {
        first_layer.media_offset = cut_source;
    }

    let mut second_layer = layer.clone();
    second_layer.media_start = round6(at);
    second_layer.media_freeze = second_freeze;
    if !reversed {
        second_layer.media_offset = round6(media_sound_time(layer, to.unwrap_or(at)));
    }
    second_layer.media_duration =
        if !reversed && (!layer.media_duration.is_finite() || layer.media_duration <= 0.0) {
            0.0
        } else {
            round6(rest_length)
        };

    let move_skip = |a: &Animation| -> Animation {
        if let Some(t) = to
            && skip > 0.0
            && a.start() >= t
        {
            let mut c = a.clone();
            let ns = round6(c.start() - skip);
            match &mut c {
                Animation::In(x) | Animation::Out(x) | Animation::Custom(x) => x.start = ns,
                Animation::Hide(x) | Animation::Show(x) => x.start = ns,
                Animation::ChangeText(x) => x.start = ns,
                Animation::Counter(x) => x.start = ns,
                Animation::Composed(x) => x.start = ns,
                Animation::Effect(x) => x.start = ns,
            }
            return c;
        }
        a.clone()
    };

    let first_end = at;
    let second_end = if end.is_finite() {
        end - skip
    } else {
        at + 1.0
    };
    let timeline = |from: f64, until: f64| -> [f64; 3] {
        [
            round6(from).max(0.0),
            round6((from + until) / 2.0).max(0.0),
            round6(until).max(0.0),
        ]
    };

    let mut late_ones = Vec::new();
    let mut early_ones = Vec::new();
    for (idx, anim) in layer.animations.iter().enumerate() {
        if matches!(anim, Animation::Hide(_) | Animation::Show(_)) {
            continue;
        }
        if anim.start() >= at {
            late_ones.push(idx);
        }
        if animation_end(layer, anim) <= at {
            early_ones.push(idx);
        }
    }

    let mut first_times = vec![0.0];
    first_times.extend_from_slice(&timeline(start, first_end - 1e-3));
    let drop_first = kept_animations(&first_layer, &late_ones, &first_times);

    second_layer.animations = layer.animations.iter().map(&move_skip).collect();
    let second_times = timeline(at, second_end);
    let drop_second = kept_animations(&second_layer, &early_ones, &second_times);

    let mut next_doc = copied.document;
    if let Some(s) = next_doc.scenes.iter_mut().find(|s| s.id == scene_id) {
        for item in &mut s.layers {
            if item.id == layer_id {
                item.media_duration = first_layer.media_duration;
                item.media_freeze = first_layer.media_freeze;
                if reversed {
                    item.media_offset = first_layer.media_offset;
                }
                let filtered: Vec<Animation> = item
                    .animations
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !drop_first.contains(i))
                    .map(|(_, a)| a.clone())
                    .collect();
                item.animations = visible_until(&filtered, at);
            } else if item.id == copy_id {
                item.media_start = second_layer.media_start;
                item.media_freeze = second_layer.media_freeze;
                if !reversed {
                    item.media_offset = second_layer.media_offset;
                }
                item.media_duration = second_layer.media_duration;
                let filtered: Vec<Animation> = item
                    .animations
                    .iter()
                    .enumerate()
                    .filter(|(i, _)| !drop_second.contains(i))
                    .map(|(_, a)| move_skip(a))
                    .collect();
                let kept = visible_from(&filtered, at);
                let ends = second_end.is_finite()
                    && !reversed
                    && second_layer.media_duration > 0.0
                    && second_layer.media_freeze != MediaFreeze::Last;
                item.animations = if ends {
                    visible_until(&kept, second_end)
                } else {
                    kept
                };
            }
        }
    }

    Ok(SplitLayerResult {
        document: next_doc,
        copy_id,
    })
}

// ---------------------------------------------------------------------------
// Media play fields & replace_media (`engine/mediaPlay.js`, `engine/replaceMedia.js`)
// ---------------------------------------------------------------------------

/// Clamp and apply one Play field edit (`engine/mediaPlay.js playFieldPatch`).
pub fn play_field_patch(
    layer: &Layer,
    field: &str,
    value: &Value,
) -> Result<Map<String, Value>, OpsError> {
    let mut out = Map::new();
    let stored = if layer.media_duration > 0.0 {
        layer.media_duration
    } else {
        0.0
    };
    match field {
        "mediaStart" => {
            let num = value.as_f64().unwrap_or(0.0);
            let clamped = round6(num.clamp(0.0, (MAX_TIME - stored).max(0.0)));
            out.insert("mediaStart".to_string(), Value::from(clamped));
        }
        "mediaOffset" => {
            let num = value.as_f64().unwrap_or(0.0);
            let offset = round6(num.clamp(0.0, max_play_offset(layer)));
            let longest = max_play_duration(layer, layer.media_start, offset);
            out.insert("mediaOffset".to_string(), Value::from(offset));
            if stored > longest {
                out.insert("mediaDuration".to_string(), Value::from(longest));
            }
        }
        "mediaDuration" => {
            let num = value.as_f64().unwrap_or(0.0);
            let longest = max_play_duration(layer, layer.media_start, layer.media_offset);
            let min_dur = MIN_PLAY_SECONDS.min(longest);
            let clamped = round6(num.clamp(min_dur, longest));
            out.insert("mediaDuration".to_string(), Value::from(clamped));
        }
        "mediaFreeze" => {
            let s = value.as_str().unwrap_or("");
            if !matches!(s, "none" | "first" | "last" | "both") {
                return Err(OpsError::Operation(
                    "Freeze must be none, first, last, or both.".to_string(),
                ));
            }
            out.insert("mediaFreeze".to_string(), Value::String(s.to_string()));
        }
        "volume" => {
            let num = value.as_f64().unwrap_or(1.0);
            out.insert("volume".to_string(), Value::from(num.clamp(0.0, 1.0)));
        }
        _ => {
            return Err(OpsError::Operation(format!(
                "{field} is not a Play setting."
            )));
        }
    }
    Ok(out)
}

/// Uploaded media metadata record passed into `replace_media`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct UploadedMediaRecord {
    pub id: String,
    pub src: String,
    pub mime: String,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub duration: Option<f64>,
    #[serde(default)]
    pub animated: Option<bool>,
    #[serde(default)]
    pub frame_count: Option<u32>,
    #[serde(default)]
    pub measurement_succeeded: Option<bool>,
    #[serde(default)]
    pub log: Option<String>,
}

/// Extract a UUID+extension media ID from `/api/media/<id>` (`engine/replaceMedia.js`).
pub fn media_id_from_source(src: &str) -> Option<String> {
    let rest = src.strip_prefix("/api/media/")?;
    let id = rest.split(['?', '#']).next().unwrap_or(rest);
    if is_valid_media_id(id) {
        Some(id.to_string())
    } else {
        None
    }
}

fn is_valid_media_id(id: &str) -> bool {
    let Some((uuid_part, ext)) = id.split_once('.') else {
        return false;
    };
    if ext.is_empty() || !ext.chars().all(|c| c.is_ascii_alphanumeric()) {
        return false;
    }
    Uuid::parse_str(uuid_part).is_ok()
}

fn is_visual_mime(mime: &str) -> bool {
    matches!(
        mime,
        "image/png" | "image/jpeg" | "image/webp" | "image/gif" | "video/mp4" | "video/webm"
    )
}

fn is_audio_mime(mime: &str) -> bool {
    matches!(
        mime,
        "audio/mpeg" | "audio/wav" | "audio/x-wav" | "audio/mp4" | "audio/ogg" | "audio/webm"
    )
}

/// Verify replacing `layer` with `replacement` will not invalidate any instance's `src` override.
pub fn assert_replacement_keeps_overrides(
    document: &Document,
    layer: &Layer,
    replacement: &Layer,
) -> Result<(), OpsError> {
    if layer.layer_type == replacement.layer_type
        || overridable_keys(replacement.layer_type).contains(&"src")
    {
        return Ok(());
    }
    let scenes_by_id: HashMap<&str, &Scene> =
        document.scenes.iter().map(|s| (s.id.as_str(), s)).collect();
    for scene in &document.scenes {
        for instance in &scene.layers {
            if instance.layer_type != LayerType::Component {
                continue;
            }
            let Some(ref overrides) = instance.component_overrides else {
                continue;
            };
            for (path, entry) in overrides {
                if !entry.contains_key("src") {
                    continue;
                }
                if let Some(res) = resolve_component_path(instance, &scenes_by_id, path)
                    && res.layer.id == layer.id
                {
                    return Err(OpsError::Operation(
                            "Media wasn't replaced: an instance has an image source override on this layer. Keep an image/GIF source, or reset or detach the customized instances before changing the main component to video."
                                .to_string(),
                        ));
                }
            }
        }
    }
    Ok(())
}

/// Produce the replacement media layer from an uploaded record (`engine/replaceMedia.js`).
pub fn layer_with_replacement_media(
    layer: &Layer,
    media: &UploadedMediaRecord,
    previous_media: Option<&UploadedMediaRecord>,
    scene_duration: f64,
) -> Result<Layer, OpsError> {
    if !matches!(
        layer.layer_type,
        LayerType::Image | LayerType::Video | LayerType::Audio
    ) {
        return Err(OpsError::Operation(
            "Replace Media needs an image, video, or audio media layer.".to_string(),
        ));
    }
    if !is_valid_media_id(&media.id) || media.src != format!("/api/media/{}", media.id) {
        return Err(OpsError::Operation(
            "The uploaded media was not found. Use an existing local media ID.".to_string(),
        ));
    }
    if media.measurement_succeeded == Some(false) {
        return Err(OpsError::Operation(
            "The uploaded media could not be decoded. Choose a readable media file.".to_string(),
        ));
    }
    let audio = is_audio_mime(&media.mime);
    let visual = is_visual_mime(&media.mime);
    if (layer.layer_type == LayerType::Audio && !audio)
        || (layer.layer_type != LayerType::Audio && !visual)
    {
        return Err(OpsError::Operation(
            "Audio can only replace audio; image, GIF and video can replace each other."
                .to_string(),
        ));
    }
    let new_type = if audio {
        LayerType::Audio
    } else if media.mime.starts_with("video/") {
        LayerType::Video
    } else {
        LayerType::Image
    };

    let mut next = layer.clone();
    next.src = media.src.clone();
    next.layer_type = new_type;
    if new_type != LayerType::Video {
        next.extra.remove("subjectBoxes");
        next.extra.remove("askShows");
        next.log = None;
    } else {
        next.log = media.log.clone();
    }

    let source_id = media_id_from_source(&layer.src);
    if let (Some(sid), Some(prev)) = (source_id, previous_media)
        && media_id_from_source(&prev.src).as_deref() == Some(sid.as_str())
        && prev.name.as_deref() == Some(layer.name.as_str())
        && let Some(ref new_name) = media.name
    {
        next.name = new_name.clone();
    }

    let src_dur = media
        .duration
        .filter(|d| d.is_finite() && *d > 0.0)
        .map(|d| d.min(MAX_MEDIA_SECONDS))
        .unwrap_or(0.0);
    let animated = media.animated == Some(true) || media.frame_count.unwrap_or(0) > 1;
    let next_timed =
        new_type == LayerType::Video || new_type == LayerType::Audio || (animated && src_dur > 0.0);
    let had_play = matches!(layer.layer_type, LayerType::Video | LayerType::Audio)
        || (is_gif_layer(layer) && layer.media_duration > 0.0);

    if !next_timed || !had_play {
        next.media_start = 0.0;
        next.media_offset = 0.0;
        next.media_freeze = MediaFreeze::None;
        if new_type == LayerType::Image && (!animated || !src_dur.is_finite() || src_dur <= 0.0) {
            next.media_source_duration = 0.0;
            next.media_duration = 0.0;
        } else {
            next.media_source_duration = src_dur;
            next.media_duration = if src_dur > 0.0 {
                src_dur.min(scene_duration).min(MAX_TIME)
            } else {
                0.0
            };
        }
    } else {
        next.media_source_duration = src_dur;
        let mut probe = layer.clone();
        probe.layer_type = if new_type == LayerType::Image {
            LayerType::Video
        } else {
            new_type
        };
        probe.media_source_duration = src_dur;
        let offset = round6(layer.media_offset.clamp(0.0, max_play_offset(&probe)));
        probe.media_offset = offset;
        let longest_after_offset = max_play_duration(&probe, probe.media_start, offset);
        let mut dur = if layer.media_duration > 0.0 {
            layer.media_duration.min(longest_after_offset)
        } else {
            0.0
        };
        let start = round6(layer.media_start.clamp(0.0, (MAX_TIME - dur).max(0.0)));
        probe.media_start = start;
        if layer.media_duration > 0.0 {
            let longest = max_play_duration(&probe, probe.media_start, probe.media_offset);
            dur = round6(dur.clamp(MIN_PLAY_SECONDS.min(longest), longest));
        }
        next.media_start = start;
        next.media_offset = offset;
        next.media_duration = dur;
        next.media_freeze = layer.media_freeze;
    }

    Ok(next)
}
