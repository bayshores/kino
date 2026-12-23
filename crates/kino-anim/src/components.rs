//! Linked components, deterministic ID expansion, nested component overrides, and animation shifts.

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_geom::prng::stable_hash_with_salt;
use kino_schema::{
    Animation, ComponentVisibility, Document, Layer, LayerType, MAX_TIME, PlaybackWindow, Scene,
    TimeBend, create_layer_with_id, is_valid_id,
};
use kino_text::FontRegistry;
use serde_json::{Map, Value};

use crate::AnimError;
use crate::bend;
use crate::effects::relink_inputs;
use crate::evaluate::{
    animation_tree_entries, box_style_patch, effective_box_style, is_legacy_style_override,
    legacy_box_styles,
};
use crate::playback::get_scene_playback_duration;
use crate::still::{hold_programs, is_reduced};
use crate::unseen::{Read, mark};

/// Maximum nested component expansion depth.
pub const MAX_COMPONENT_DEPTH: usize = 16;
/// Maximum expanded layers in a materialized scene.
pub const MAX_EXPANDED_LAYERS: usize = 10_000;
/// Maximum parent-chain depth checked for cycles.
pub const MAX_PARENT_DEPTH: usize = 10_000;
/// Maximum number of segments in a component override path (`1 + 16`).
pub const MAX_COMPONENT_PATH_SEGMENTS: usize = 17;
pub const MAX_OVERRIDES_PER_INSTANCE: usize = 500;
pub const MAX_OVERRIDES_PER_DOCUMENT: usize = 10_000;

/// Type alias for a component instance's override map (`componentPath -> { property -> value }`).
pub type OverrideMap = BTreeMap<String, BTreeMap<String, Value>>;

const COMMON_KEYS: &[&str] = &[
    "name",
    "visible",
    "x",
    "y",
    "rotation",
    "opacity",
    "blendMode",
    "blur",
    "shadow",
];
const BACKDROP_STYLE_KEYS: &[&str] = &["backgroundBlur", "glass"];
const FILL_KEYS: &[&str] = &["fill", "fillEnabled"];
const STROKE_KEYS: &[&str] = &["stroke", "strokeWidth", "strokeAlign"];
const CORNER_KEYS: &[&str] = &["radius", "cornerRadii"];
const SIZE_KEYS: &[&str] = &["width", "height"];
const TEXT_KEYS: &[&str] = &[
    "text",
    "textStyleRanges",
    "fontFamily",
    "fontSource",
    "fontSize",
    "fontWeight",
    "fontStyle",
    "lineHeight",
    "letterSpacing",
    "textAlign",
    "verticalAlign",
    "textCase",
];
const IMAGE_KEYS: &[&str] = &["src", "mediaSourceDuration"];
const SOUND_KEYS: &[&str] = &["volume"];

/// Returns the property names an instance is allowed to override on `layer`.
pub fn overridable_keys(layer_type: LayerType) -> Vec<&'static str> {
    let mut keys = Vec::with_capacity(32);
    keys.extend_from_slice(COMMON_KEYS);
    if layer_type != LayerType::Audio {
        keys.extend_from_slice(BACKDROP_STYLE_KEYS);
    }
    if matches!(
        layer_type,
        LayerType::Rectangle
            | LayerType::Ellipse
            | LayerType::Star
            | LayerType::Path
            | LayerType::Text
            | LayerType::Group
    ) {
        keys.extend_from_slice(FILL_KEYS);
    }
    if matches!(
        layer_type,
        LayerType::Rectangle
            | LayerType::Ellipse
            | LayerType::Star
            | LayerType::Path
            | LayerType::Text
            | LayerType::Group
            | LayerType::Image
            | LayerType::Video
    ) {
        keys.extend_from_slice(STROKE_KEYS);
    }
    if matches!(
        layer_type,
        LayerType::Rectangle | LayerType::Group | LayerType::Image | LayerType::Video
    ) {
        keys.extend_from_slice(CORNER_KEYS);
    }
    if layer_type == LayerType::Group {
        keys.push("clipContent");
    }
    if matches!(
        layer_type,
        LayerType::Rectangle
            | LayerType::Ellipse
            | LayerType::Star
            | LayerType::Image
            | LayerType::Video
    ) {
        keys.extend_from_slice(SIZE_KEYS);
    }
    if layer_type == LayerType::Text {
        keys.extend_from_slice(TEXT_KEYS);
    }
    if layer_type == LayerType::Image {
        keys.extend_from_slice(IMAGE_KEYS);
    }
    if matches!(layer_type, LayerType::Video | LayerType::Audio) {
        keys.extend_from_slice(SOUND_KEYS);
    }
    keys
}

/// All property names overridable on at least one layer type.
pub fn all_component_override_keys() -> HashSet<&'static str> {
    let mut all = HashSet::new();
    for lt in LayerType::ALL {
        for key in overridable_keys(lt) {
            all.insert(key);
        }
    }
    all
}

/// Joins a component path prefix and source layer ID (`"card"` + `"photo"` -> `"card/photo"`).
pub fn join_component_path(prefix: &str, layer_id: &str) -> String {
    if prefix.is_empty() {
        layer_id.to_string()
    } else {
        format!("{prefix}/{layer_id}")
    }
}

/// Validates a component path string, returning `Some(reason)` on error or `None` when valid.
pub fn component_path_problem(component_path: &str) -> Option<String> {
    if component_path.is_empty() {
        return Some("must be layer IDs joined with /".to_string());
    }
    let segments: Vec<&str> = component_path.split('/').collect();
    if segments.len() > MAX_COMPONENT_PATH_SEGMENTS {
        return Some(format!(
            "names {} layers; a path names at most {MAX_COMPONENT_PATH_SEGMENTS}",
            segments.len()
        ));
    }
    for segment in segments {
        if !is_valid_id(segment) {
            return Some(if segment.is_empty() {
                "has an empty part, which is not a layer ID (letters, numbers, dot, underscore, colon or hyphen)".to_string()
            } else {
                format!(
                    "has \"{segment}\", which is not a layer ID (letters, numbers, dot, underscore, colon or hyphen)"
                )
            });
        }
    }
    None
}

/// True when an override map is present and non-empty.
pub fn has_overrides(overrides: Option<&OverrideMap>) -> bool {
    overrides.is_some_and(|m| !m.is_empty())
}

/// Extracts overrides targeting nested instance `layer_id` with the `"{layer_id}/"` prefix stripped.
pub fn overrides_under(overrides: Option<&OverrideMap>, layer_id: &str) -> OverrideMap {
    let mut result = OverrideMap::new();
    let Some(map) = overrides else {
        return result;
    };
    let prefix = format!("{layer_id}/");
    for (path, entry) in map {
        if let Some(rest) = path.strip_prefix(&prefix) {
            result.insert(rest.to_string(), entry.clone());
        }
    }
    result
}

/// Merges `inner` and `outer` override maps property by property; `outer` wins on conflicts.
pub fn merge_overrides(inner: Option<&OverrideMap>, outer: Option<&OverrideMap>) -> OverrideMap {
    let mut result = OverrideMap::new();
    for source in [inner, outer].into_iter().flatten() {
        for (path, entry) in source {
            let target = result.entry(path.clone()).or_default();
            for (k, v) in entry {
                target.insert(k.clone(), v.clone());
            }
        }
    }
    result
}

/// Shifts absolute `x`/`y` endpoints, motion path control points, keys, and composed children by `(dx, dy)`.
pub fn shift_animation(animation: &Animation, dx: f64, dy: f64) -> Animation {
    if dx == 0.0 && dy == 0.0 {
        return animation.clone();
    }
    let shift_values = |values: &BTreeMap<String, Value>| -> BTreeMap<String, Value> {
        let mut out = values.clone();
        if let Some(x) = out.get("x").and_then(|v| v.as_f64()) {
            out.insert("x".to_string(), Value::from(x + dx));
        }
        if let Some(y) = out.get("y").and_then(|v| v.as_f64()) {
            out.insert("y".to_string(), Value::from(y + dy));
        }
        out
    };
    match animation {
        Animation::Composed(c) => {
            let mut next = c.clone();
            next.animations = c
                .animations
                .iter()
                .map(|child| shift_animation(child, dx, dy))
                .collect();
            Animation::Composed(next)
        }
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            let mut next = t.clone();
            next.from = shift_values(&t.from);
            next.to = shift_values(&t.to);
            if let Some(mp) = &t.motion_path {
                let mut shifted_mp = mp.clone();
                for pt in &mut shifted_mp.points {
                    pt.x += dx;
                    pt.y += dy;
                }
                next.motion_path = Some(shifted_mp);
            }
            if let Some(keys) = &t.keys {
                next.keys = Some(
                    keys.iter()
                        .map(|k| {
                            let mut nk = k.clone();
                            nk.value = shift_values(&k.value);
                            nk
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

/// Applies one override entry to `layer`, updating `inactiveBoxStyles`, clearing stale
/// `textStyleRanges` on text change, and shifting position animations when `x`/`y` changes.
pub fn apply_component_override(layer: &Layer, entry: &BTreeMap<String, Value>) -> Layer {
    if entry.is_empty() {
        return layer.clone();
    }
    let allowed = overridable_keys(layer.layer_type);
    let mut applicable = BTreeMap::new();
    for key in allowed {
        if let Some(val) = entry.get(key) {
            applicable.insert(key.to_string(), val.clone());
        }
    }
    if applicable.is_empty() {
        return layer.clone();
    }
    let patch = box_style_patch(layer, &applicable);

    let Ok(mut obj) = serde_json::to_value(layer) else {
        return layer.clone();
    };
    let Some(map) = obj.as_object_mut() else {
        return layer.clone();
    };

    let mut changed = false;
    let has_src = entry.contains_key("src");
    for (key, val) in &patch {
        if key == "mediaSourceDuration" && !has_src {
            continue;
        }
        if map.get(key) == Some(val) {
            continue;
        }
        map.insert(key.clone(), val.clone());
        changed = true;
    }
    if !changed {
        return layer.clone();
    }
    if layer.layer_type == LayerType::Text
        && map.get("text").and_then(|v| v.as_str()) != Some(layer.text.as_str())
        && !patch.contains_key("textStyleRanges")
    {
        map.remove("textStyleRanges");
    }

    let Ok(mut next) = serde_json::from_value::<Layer>(obj) else {
        return layer.clone();
    };
    let dx = next.x - layer.x;
    let dy = next.y - layer.y;
    if (dx != 0.0 || dy != 0.0) && !layer.animations.is_empty() {
        next.animations = layer
            .animations
            .iter()
            .map(|anim| shift_animation(anim, dx, dy))
            .collect();
    }
    next
}

/// Applies one level of overrides (single-segment layer IDs) to `layers`.
pub fn apply_component_overrides(layers: &[Layer], overrides: Option<&OverrideMap>) -> Vec<Layer> {
    let Some(map) = overrides else {
        return layers.to_vec();
    };
    if map.is_empty() {
        return layers.to_vec();
    }
    layers
        .iter()
        .map(|layer| match map.get(&layer.id) {
            Some(entry) => apply_component_override(layer, entry),
            None => layer.clone(),
        })
        .collect()
}

/// Resolved layer inside a component hierarchy (`layer` = source layer, `inherited` = with nested
/// overrides applied, `chain` = nested component instance IDs outermost first).
#[derive(Debug, Clone)]
pub struct ResolvedComponentPath {
    pub layer: Layer,
    pub inherited: Layer,
    pub chain: Vec<String>,
}

/// Resolves a `"card/photo"` component path starting from `instance`.
pub fn resolve_component_path(
    instance: &Layer,
    scenes_by_id: &HashMap<&str, &Scene>,
    component_path: &str,
) -> Option<ResolvedComponentPath> {
    if component_path_problem(component_path).is_some() {
        return None;
    }
    let segments: Vec<&str> = component_path.split('/').collect();
    let mut scene = scenes_by_id.get(instance.component_scene_id.as_deref()?)?;
    let mut chain_layers: Vec<&Layer> = Vec::new();
    let mut target_layer: Option<&Layer> = None;

    for (position, seg) in segments.iter().enumerate() {
        let found = scene.layers.iter().find(|l| l.id == *seg)?;
        target_layer = Some(found);
        if position == segments.len() - 1 {
            break;
        }
        if found.layer_type != LayerType::Component {
            return None;
        }
        chain_layers.push(found);
        scene = scenes_by_id.get(found.component_scene_id.as_deref()?)?;
    }

    let source_layer = target_layer?.clone();
    let mut inherited = source_layer.clone();
    for position in (0..chain_layers.len()).rev() {
        let rest = segments[position + 1..].join("/");
        if let Some(overrides) = chain_layers[position].component_overrides.as_ref()
            && let Some(entry) = overrides.get(&rest)
        {
            inherited = apply_component_override(&inherited, entry);
        }
    }

    Some(ResolvedComponentPath {
        layer: source_layer,
        inherited,
        chain: chain_layers.into_iter().map(|l| l.id.clone()).collect(),
    })
}

/// Normalizes and cleans an instance's `componentOverrides`, including `legacyStyleOverrides`
/// migration handling.
pub fn normalize_component_overrides(
    instance: &mut Layer,
    scenes_by_id: &HashMap<&str, &Scene>,
) -> Result<(), AnimError> {
    let legacy_styles = instance
        .extra
        .remove("legacyStyleOverrides")
        .and_then(|v| v.as_bool())
        .unwrap_or(false);
    let Some(raw) = instance.component_overrides.take() else {
        return Ok(());
    };
    if raw.len() > MAX_OVERRIDES_PER_INSTANCE {
        return Err(AnimError::InvalidParameter(format!(
            "layer.{}.componentOverrides: cannot hold more than {MAX_OVERRIDES_PER_INSTANCE} component paths",
            instance.id
        )));
    }
    let all_allowed = all_component_override_keys();
    for (component_path, entry) in &raw {
        if let Some(problem) = component_path_problem(component_path) {
            return Err(AnimError::InvalidParameter(format!(
                "layer.{}.componentOverrides[\"{component_path}\"]: is not a component path: it {problem}",
                instance.id
            )));
        }
        if entry.is_empty() {
            return Err(AnimError::InvalidParameter(format!(
                "layer.{}.componentOverrides[\"{component_path}\"]: must be an object with at least one overridden property",
                instance.id
            )));
        }
        for key in entry.keys() {
            if !all_allowed.contains(key.as_str()) {
                return Err(AnimError::InvalidParameter(format!(
                    "layer.{}.componentOverrides[\"{component_path}\"].{key}: can't be overridden on an instance",
                    instance.id
                )));
            }
        }
    }

    let mut result = OverrideMap::new();
    for (component_path, entry) in raw {
        let Some(resolved) = resolve_component_path(instance, scenes_by_id, &component_path) else {
            continue;
        };
        let inherited = resolved.inherited;
        let allowed = overridable_keys(inherited.layer_type);
        let applicable: Vec<&str> = allowed
            .into_iter()
            .filter(|k| {
                entry.contains_key(*k)
                    && !(legacy_styles && is_legacy_style_override(&inherited, k))
            })
            .collect();
        if applicable.is_empty() {
            continue;
        }
        let mut patch = BTreeMap::new();
        for k in &applicable {
            patch.insert((*k).to_string(), entry[*k].clone());
        }
        let checked_layer = apply_component_override(&inherited, &patch);
        let checked_val = serde_json::to_value(&checked_layer).unwrap_or(Value::Null);
        let inherited_style = effective_box_style(&inherited);
        let inherited_val = serde_json::to_value(&inherited_style).unwrap_or(Value::Null);

        let mut kept = BTreeMap::new();
        for k in &applicable {
            let Some(v) = checked_val.get(*k) else {
                continue;
            };
            let mut single = BTreeMap::new();
            single.insert((*k).to_string(), v.clone());
            let activates = box_style_patch(&inherited, &single).contains_key("inactiveBoxStyles");
            if inherited_val.get(*k) != Some(v) || activates {
                kept.insert((*k).to_string(), v.clone());
            }
        }
        if kept.contains_key("src")
            && applicable.contains(&"mediaSourceDuration")
            && let Some(dur) = checked_val.get("mediaSourceDuration")
        {
            kept.insert("mediaSourceDuration".to_string(), dur.clone());
        }
        if !kept.contains_key("src") {
            kept.remove("mediaSourceDuration");
        }
        if !kept.is_empty() {
            result.insert(component_path, kept);
        }
    }
    if !result.is_empty() {
        instance.component_overrides = Some(result);
    }
    Ok(())
}

/// Options for `expand_components`.
#[derive(Default)]
pub struct ExpandComponentsOptions<'a> {
    pub selected_id: Option<&'a str>,
    pub fresh_ids: bool,
    pub camera: bool,
    pub fonts: Option<&'a FontRegistry>,
}

fn fail_component(message: impl AsRef<str>) -> AnimError {
    AnimError::InvalidParameter(format!("Component: {}", message.as_ref()))
}

fn assert_source_scene(scene: &Scene) -> Result<(), AnimError> {
    if !scene.is_component {
        return Err(fail_component(format!(
            "source scene \"{}\" is not marked as a component.",
            scene.id
        )));
    }
    if scene.id.is_empty() {
        return Err(fail_component("source scene must have an ID."));
    }
    if !scene.width.is_finite() || scene.width <= 0.0 {
        return Err(fail_component(format!(
            "source scene \"{}\" has an invalid width.",
            scene.id
        )));
    }
    if !scene.height.is_finite() || scene.height <= 0.0 {
        return Err(fail_component(format!(
            "source scene \"{}\" has an invalid height.",
            scene.id
        )));
    }
    Ok(())
}

fn add_time(value: f64, offset: f64, label: &str) -> Result<f64, AnimError> {
    let start = value + offset;
    if !start.is_finite() || start < 0.0 || start > MAX_TIME {
        return Err(fail_component(format!(
            "{label} exceeds the {MAX_TIME}-second timeline limit after component offsets are applied."
        )));
    }
    Ok(start)
}

fn collect_used_ids(document: &Document) -> (HashSet<String>, HashSet<String>) {
    let mut layer_ids = HashSet::new();
    let mut animation_ids = HashSet::new();
    for scene in &document.scenes {
        if let Ok(entries) = animation_tree_entries(&scene.background_animations, false, true) {
            for entry in entries {
                animation_ids.insert(entry.stored.id().to_string());
            }
        }
        for layer in &scene.layers {
            layer_ids.insert(layer.id.clone());
            if let Ok(entries) = animation_tree_entries(&layer.animations, false, true) {
                for entry in entries {
                    animation_ids.insert(entry.stored.id().to_string());
                }
            }
        }
    }
    (layer_ids, animation_ids)
}

fn create_deterministic_id(used_ids: &mut HashSet<String>, key: &str) -> Result<String, AnimError> {
    for salt in 0..1_000u32 {
        let id = format!("c-{}", stable_hash_with_salt(key, salt));
        if used_ids.contains(&id) {
            continue;
        }
        used_ids.insert(id.clone());
        return Ok(id);
    }
    Err(fail_component(
        "could not allocate a unique materialized ID.",
    ))
}

fn create_fresh_id(used_ids: &mut HashSet<String>, counter: &mut u64) -> Result<String, AnimError> {
    for _ in 0..1_000 {
        *counter += 1;
        let id = format!(
            "detached-{}",
            stable_hash_with_salt(&counter.to_string(), *counter as u32)
        );
        if used_ids.contains(&id) {
            continue;
        }
        used_ids.insert(id.clone());
        return Ok(id);
    }
    Err(fail_component("could not allocate a unique detached ID."))
}

fn set_animation_id_and_start(anim: &mut Animation, id: String, start: Option<f64>) {
    match anim {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            t.id = id;
            if let Some(s) = start {
                t.start = s;
            }
        }
        Animation::Hide(v) | Animation::Show(v) => {
            v.id = id;
            if let Some(s) = start {
                v.start = s;
            }
        }
        Animation::ChangeText(c) => {
            c.id = id;
            if let Some(s) = start {
                c.start = s;
            }
        }
        Animation::Counter(c) => {
            c.id = id;
            if let Some(s) = start {
                c.start = s;
            }
        }
        Animation::Composed(c) => {
            c.id = id;
            if let Some(s) = start {
                c.start = s;
            }
        }
        Animation::Effect(e) => {
            e.id = id;
            if let Some(s) = start {
                e.start = s;
            }
        }
    }
}

fn remap_animations(
    animations: &[Animation],
    used_animation_ids: &mut HashSet<String>,
    fresh_counter: &mut u64,
    prefix: &str,
    time_offset: f64,
    fresh_ids: bool,
    preserve_root_id: bool,
) -> Result<Vec<Animation>, AnimError> {
    #[allow(clippy::too_many_arguments)]
    fn remap(
        animation: &Animation,
        index: usize,
        root: bool,
        parent_key: &str,
        used_animation_ids: &mut HashSet<String>,
        fresh_counter: &mut u64,
        prefix: &str,
        time_offset: f64,
        fresh_ids: bool,
        preserve_root_id: bool,
    ) -> Result<Animation, AnimError> {
        let mut result = animation.clone();
        let orig_id = if animation.id().is_empty() {
            index.to_string()
        } else {
            animation.id().to_string()
        };
        let key = format!("{parent_key}\0animation\0{orig_id}");
        let new_id = if root && preserve_root_id {
            animation.id().to_string()
        } else if fresh_ids {
            create_fresh_id(used_animation_ids, fresh_counter)?
        } else {
            create_deterministic_id(used_animation_ids, &format!("{prefix}{key}"))?
        };
        let new_start = if root {
            Some(add_time(
                animation.start(),
                time_offset,
                &format!("animation \"{}\"", animation.name()),
            )?)
        } else {
            None
        };
        set_animation_id_and_start(&mut result, new_id, new_start);
        if let Animation::Composed(c) = &mut result {
            let children = c.animations.clone();
            let mut remapped = Vec::with_capacity(children.len());
            for (ci, child) in children.iter().enumerate() {
                remapped.push(remap(
                    child,
                    ci,
                    false,
                    &key,
                    used_animation_ids,
                    fresh_counter,
                    prefix,
                    time_offset,
                    fresh_ids,
                    preserve_root_id,
                )?);
            }
            c.animations = remapped;
        }
        Ok(result)
    }

    let mut out = Vec::with_capacity(animations.len());
    for (index, anim) in animations.iter().enumerate() {
        out.push(remap(
            anim,
            index,
            true,
            "",
            used_animation_ids,
            fresh_counter,
            prefix,
            time_offset,
            fresh_ids,
            preserve_root_id,
        )?);
    }
    Ok(out)
}

fn effective_visibility(
    layer: &Layer,
    by_id: &HashMap<&str, &Layer>,
    inherited_visible: bool,
) -> Result<bool, AnimError> {
    if !inherited_visible {
        return Ok(false);
    }
    let mut current = Some(layer);
    let mut visited = HashSet::new();
    while let Some(node) = current {
        if !visited.insert(node.id.as_str()) {
            return Err(fail_component(format!(
                "layer parent hierarchy contains a cycle at \"{}\".",
                node.id
            )));
        }
        if visited.len() >= MAX_PARENT_DEPTH {
            return Err(fail_component(format!(
                "layer parent hierarchy exceeds {MAX_PARENT_DEPTH} levels."
            )));
        }
        if !node.visible {
            return Ok(false);
        }
        match node.parent_id.as_deref() {
            None => current = None,
            Some(pid) => {
                let parent = by_id.get(pid).ok_or_else(|| {
                    fail_component(format!(
                        "layer hierarchy references missing parent \"{pid}\"."
                    ))
                })?;
                current = Some(*parent);
            }
        }
    }
    Ok(true)
}

fn inherited_windows(
    layer: &Layer,
    by_id: &HashMap<&str, &Layer>,
    parent_windows: &[PlaybackWindow],
    offset: f64,
) -> Result<Vec<PlaybackWindow>, AnimError> {
    let mut ancestry = Vec::new();
    let mut visited = HashSet::new();
    let mut current = Some(layer);
    while let Some(node) = current {
        if !visited.insert(node.id.as_str()) {
            return Err(fail_component("cyclic playback parent hierarchy."));
        }
        ancestry.push(node);
        current = node
            .parent_id
            .as_deref()
            .and_then(|pid| by_id.get(pid).copied());
    }
    ancestry.reverse();
    let mut windows = parent_windows.to_vec();
    for ancestor in ancestry {
        for original in &ancestor.playback_windows {
            let win = PlaybackWindow {
                start: original.start + offset,
                end: original.end + offset,
                visibility: original.visibility,
                hold: original.hold,
            };
            if let Some(existing) = windows.iter_mut().find(|entry| {
                entry.start == win.start
                    && entry.end == win.end
                    && entry.visibility == win.visibility
            }) {
                existing.hold |= win.hold;
            } else {
                windows.push(win);
            }
        }
    }
    Ok(windows)
}

fn remove_component_metadata(layer: &mut Layer) {
    layer.extra.remove("componentOwnerId");
    layer.extra.remove("componentSourceSceneId");
    layer.extra.remove("componentPath");
    layer.extra.remove("componentOverridden");
    layer.extra.remove("componentBackground");
    layer.component_scene_id = None;
    layer.component_start = None;
    layer.component_visibility = None;
    layer.component_background_enabled = None;
    layer.component_overrides = None;
}

struct MaterializeCtx<'a> {
    document: &'a Document,
    scenes_by_id: HashMap<&'a str, &'a Scene>,
    output_layers: Vec<Layer>,
    used_layer_ids: HashSet<String>,
    used_animation_ids: HashSet<String>,
    fresh_counter: u64,
    fresh_ids: bool,
    fonts: Option<&'a FontRegistry>,
}

struct InstanceFrame<'a> {
    owner_id: &'a str,
    parent_id: Option<String>,
    parent_path: String,
    outer_time_offset: f64,
    depth: usize,
    reference_stack: Vec<String>,
    inherited_visible: bool,
    playback_windows: Vec<PlaybackWindow>,
    /// The bends of the scenes around the instance that move it.
    time_bends: Vec<TimeBend>,
    wrapper_id: Option<String>,
    wrapper_path: Option<String>,
    preserve_root_animations: bool,
    overrides: Option<OverrideMap>,
    own_overrides: Option<OverrideMap>,
    component_path_prefix: String,
    wrapper_overridden: bool,
    /// A program reads this instance, or something around it, even when it is hidden.
    needed: bool,
}

fn materialize_instance(
    instance: &Layer,
    ctx: &mut MaterializeCtx<'_>,
    frame: InstanceFrame<'_>,
) -> Result<(), AnimError> {
    if frame.depth > MAX_COMPONENT_DEPTH {
        return Err(fail_component(format!(
            "nested component depth exceeds {MAX_COMPONENT_DEPTH} at instance \"{}\".",
            instance.id
        )));
    }
    let source_scene_id = instance.component_scene_id.as_deref().unwrap_or("");
    let source_scene = *ctx.scenes_by_id.get(source_scene_id).ok_or_else(|| {
        fail_component(format!(
            "instance \"{}\" references missing source scene \"{source_scene_id}\".",
            instance.id
        ))
    })?;
    assert_source_scene(source_scene)?;
    if frame
        .reference_stack
        .iter()
        .any(|id| id == &source_scene.id)
    {
        let mut cycle = frame.reference_stack.clone();
        cycle.push(source_scene.id.clone());
        return Err(fail_component(format!(
            "recursive component cycle detected ({}).",
            cycle.join(" -> ")
        )));
    }

    let source_offset = instance.component_start.unwrap_or(0.0);
    if !source_offset.is_finite() || source_offset < 0.0 || source_offset > MAX_TIME {
        return Err(fail_component(format!(
            "instance \"{}\" has an invalid componentStart.",
            instance.id
        )));
    }
    let child_offset = add_time(
        source_offset,
        frame.outer_time_offset,
        &format!("componentStart for instance \"{}\"", instance.id),
    )?;
    let playback_duration = get_scene_playback_duration(
        ctx.document,
        &source_scene.id,
        ctx.fonts,
        frame.overrides.as_ref(),
    )?;
    let window = PlaybackWindow {
        start: child_offset,
        end: child_offset + playback_duration,
        visibility: instance
            .component_visibility
            .unwrap_or(ComponentVisibility::Both),
        hold: false,
    };

    let wrapper_id = frame.wrapper_id.unwrap_or_else(|| instance.id.clone());
    let wrapper_path = frame
        .wrapper_path
        .unwrap_or_else(|| format!("{}/{}", frame.parent_path, instance.id));
    let mut wrapper = instance.clone();
    wrapper.id = wrapper_id.clone();
    wrapper.parent_id = frame.parent_id;
    wrapper.layer_type = LayerType::Group;
    wrapper.inactive_box_styles = Some(legacy_box_styles(LayerType::Group));
    wrapper.width = source_scene.width;
    wrapper.height = source_scene.height;
    wrapper.visible = frame.inherited_visible && instance.visible;
    wrapper.time_bends = frame.time_bends.clone();
    wrapper.playback_windows = frame.playback_windows.clone();
    wrapper.playback_windows.push(window.clone());
    wrapper.component_overrides = None;
    if ctx.fresh_ids {
        remove_component_metadata(&mut wrapper);
    } else {
        wrapper.extra.insert(
            "componentOwnerId".to_string(),
            Value::String(frame.owner_id.to_string()),
        );
        wrapper.extra.insert(
            "componentSourceSceneId".to_string(),
            Value::String(source_scene.id.clone()),
        );
        if !frame.component_path_prefix.is_empty() {
            wrapper.extra.insert(
                "componentPath".to_string(),
                Value::String(frame.component_path_prefix.clone()),
            );
            wrapper.extra.insert(
                "componentOverridden".to_string(),
                Value::Bool(frame.wrapper_overridden),
            );
        }
    }
    wrapper.media_start = add_time(
        instance.media_start,
        frame.outer_time_offset,
        &format!("media start for component instance \"{}\"", instance.name),
    )?;
    wrapper.component_scene_id = None;
    wrapper.component_start = None;
    wrapper.component_visibility = None;
    wrapper.component_background_enabled = None;
    wrapper.animations = remap_animations(
        &instance.animations,
        &mut ctx.used_animation_ids,
        &mut ctx.fresh_counter,
        &wrapper_path,
        frame.outer_time_offset,
        ctx.fresh_ids && !frame.preserve_root_animations,
        frame.preserve_root_animations,
    )?;
    let wrapper_visible = wrapper.visible;
    let unseen = !ctx.fresh_ids && !wrapper_visible && frame.needed;
    if unseen {
        mark(&mut wrapper, instance.visible);
    }
    ctx.output_layers.push(wrapper);
    if ctx.output_layers.len() > MAX_EXPANDED_LAYERS {
        return Err(fail_component(format!(
            "expanded scene exceeds {MAX_EXPANDED_LAYERS} layers."
        )));
    }

    let bg_key = format!("{wrapper_path}\0background\0{}", source_scene.id);
    let background_id = if ctx.fresh_ids {
        create_fresh_id(&mut ctx.used_layer_ids, &mut ctx.fresh_counter)?
    } else {
        create_deterministic_id(&mut ctx.used_layer_ids, &bg_key)?
    };
    let mut background = create_layer_with_id(LayerType::Rectangle, background_id);
    background.name = format!("{} Background", source_scene.name);
    background.parent_id = Some(wrapper_id.clone());
    background.x = 0.0;
    background.y = 0.0;
    background.width = source_scene.width;
    background.height = source_scene.height;
    background.fill = source_scene.background.clone();
    background.fill_enabled =
        source_scene.background_enabled && instance.component_background_enabled != Some(false);
    background.animations = remap_animations(
        &source_scene.background_animations,
        &mut ctx.used_animation_ids,
        &mut ctx.fresh_counter,
        &bg_key,
        child_offset,
        ctx.fresh_ids,
        false,
    )?;
    background.stroke_width = 0.0;
    background.visible = wrapper_visible;
    if unseen {
        mark(&mut background, true);
    }
    let mut child_windows = frame.playback_windows.clone();
    let mut held_window = window;
    held_window.hold = true;
    child_windows.push(held_window);
    background.playback_windows = child_windows.clone();
    background.time_bends = frame.time_bends.clone();
    background.time_bends.extend(
        bend::background_bend(source_scene)
            .map(|bend| bend::placed(bend, child_offset, child_windows.len())),
    );
    if !ctx.fresh_ids {
        background.extra.insert(
            "componentOwnerId".to_string(),
            Value::String(frame.owner_id.to_string()),
        );
        background
            .extra
            .insert("componentBackground".to_string(), Value::Bool(true));
    }
    ctx.output_layers.push(background);
    if ctx.output_layers.len() > MAX_EXPANDED_LAYERS {
        return Err(fail_component(format!(
            "expanded scene exceeds {MAX_EXPANDED_LAYERS} layers."
        )));
    }

    let original_layers = &source_scene.layers;
    let source_layers = apply_component_overrides(original_layers, frame.overrides.as_ref());
    let source_by_id: HashMap<&str, &Layer> =
        source_layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let read = Read::of(&source_layers, &source_by_id);

    let overridden_by_owner = |index: usize| -> bool {
        let Some(ref own) = frame.own_overrides else {
            return false;
        };
        let Some(orig) = original_layers.get(index) else {
            return false;
        };
        let Some(entry) = own.get(&orig.id) else {
            return false;
        };
        let allowed: HashSet<&str> = overridable_keys(orig.layer_type).into_iter().collect();
        entry.keys().any(|k| allowed.contains(k.as_str()))
    };

    let mut layer_ids: HashMap<String, String> = HashMap::with_capacity(source_layers.len());
    for source_layer in &source_layers {
        let path = format!("{wrapper_path}/{}", source_layer.id);
        let id = if ctx.fresh_ids {
            create_fresh_id(&mut ctx.used_layer_ids, &mut ctx.fresh_counter)?
        } else if source_layer.layer_type == LayerType::Component {
            create_deterministic_id(&mut ctx.used_layer_ids, &format!("{path}\0instance"))?
        } else {
            create_deterministic_id(&mut ctx.used_layer_ids, &format!("{path}\0layer"))?
        };
        layer_ids.insert(source_layer.id.clone(), id);
    }

    let mut next_reference_stack = frame.reference_stack;
    next_reference_stack.push(source_scene.id.clone());

    let bent = bend::bent_layers(source_scene);
    for (index, source_layer) in source_layers.iter().enumerate() {
        // Its camera looks only at what is inside (`RenderNode::lens`); layers that are saved into
        // the scene around it never bring one.
        if source_layer.layer_type == LayerType::Camera && ctx.fresh_ids {
            continue;
        }
        let path = format!("{wrapper_path}/{}", source_layer.id);
        let component_path = join_component_path(&frame.component_path_prefix, &source_layer.id);
        let next_parent = match source_layer.parent_id.as_deref() {
            None => Some(wrapper_id.clone()),
            Some(pid) => {
                let mapped = layer_ids.get(pid).ok_or_else(|| {
                    fail_component(format!(
                        "layer \"{}\" references missing parent \"{pid}\".",
                        source_layer.id
                    ))
                })?;
                Some(mapped.clone())
            }
        };
        let visible = effective_visibility(source_layer, &source_by_id, wrapper_visible)?;
        let windows = inherited_windows(source_layer, &source_by_id, &child_windows, child_offset)?;
        let needed = unseen || read.needs(source_layer, &source_by_id);
        let mut time_bends = frame.time_bends.clone();
        let own = source_scene.time_bend.as_ref();
        time_bends.extend(
            own.filter(|_| bent.contains(source_layer.id.as_str()))
                .map(|bend| bend::placed(bend, child_offset, child_windows.len())),
        );
        time_bends.extend(source_layer.time_bends.iter().map(|bend| TimeBend {
            knots: bend::moved(&bend.knots, child_offset),
            inside: bend.inside + child_windows.len(),
        }));

        if source_layer.layer_type == LayerType::Component {
            let nested_wrapper_id = layer_ids[&source_layer.id].clone();
            let under_level = overrides_under(frame.overrides.as_ref(), &source_layer.id);
            let merged = merge_overrides(
                source_layer.component_overrides.as_ref(),
                if under_level.is_empty() {
                    None
                } else {
                    Some(&under_level)
                },
            );
            let under_own = overrides_under(frame.own_overrides.as_ref(), &source_layer.id);
            materialize_instance(
                source_layer,
                ctx,
                InstanceFrame {
                    owner_id: frame.owner_id,
                    parent_id: next_parent,
                    parent_path: wrapper_path.clone(),
                    outer_time_offset: child_offset,
                    depth: frame.depth + 1,
                    reference_stack: next_reference_stack.clone(),
                    inherited_visible: visible,
                    playback_windows: windows,
                    time_bends,
                    wrapper_id: Some(nested_wrapper_id),
                    wrapper_path: Some(path),
                    preserve_root_animations: false,
                    overrides: if merged.is_empty() {
                        None
                    } else {
                        Some(merged)
                    },
                    own_overrides: if under_own.is_empty() {
                        None
                    } else {
                        Some(under_own)
                    },
                    component_path_prefix: component_path,
                    wrapper_overridden: overridden_by_owner(index),
                    needed,
                },
            )?;
            continue;
        }

        let mut copied = source_layer.clone();
        copied.id = layer_ids[&source_layer.id].clone();
        copied.parent_id = next_parent;
        if let Some(ground) = copied.stand.as_mut()
            && let Some(id) = layer_ids.get(&ground.on)
        {
            ground.on = id.clone();
        }
        copied.visible = visible;
        if needed && !ctx.fresh_ids {
            mark(&mut copied, source_layer.visible);
        }
        copied.playback_windows = windows;
        copied.time_bends = time_bends;
        copied.media_start = add_time(
            copied.media_start,
            child_offset,
            &format!("media start for layer \"{}\"", source_layer.name),
        )?;
        copied.animations = remap_animations(
            &source_layer.animations,
            &mut ctx.used_animation_ids,
            &mut ctx.fresh_counter,
            &path,
            child_offset,
            ctx.fresh_ids,
            false,
        )?;
        relink_inputs(&mut copied.animations, &|id| layer_ids.get(id).cloned());
        // Fresh ids mean the layers are saved, which must keep the program as written.
        if !ctx.fresh_ids && is_reduced(source_scene) {
            hold_programs(&mut copied.animations);
        }
        if !ctx.fresh_ids {
            copied.extra.insert(
                "componentOwnerId".to_string(),
                Value::String(frame.owner_id.to_string()),
            );
            copied
                .extra
                .insert("componentPath".to_string(), Value::String(component_path));
            copied.extra.insert(
                "componentOverridden".to_string(),
                Value::Bool(overridden_by_owner(index)),
            );
        } else {
            remove_component_metadata(&mut copied);
        }
        ctx.output_layers.push(copied);
        if ctx.output_layers.len() > MAX_EXPANDED_LAYERS {
            return Err(fail_component(format!(
                "expanded scene exceeds {MAX_EXPANDED_LAYERS} layers."
            )));
        }
    }
    Ok(())
}

/// Expands all component instances in `scene_id` into concrete groups and layers with
/// deterministic IDs, playback windows, and merged overrides.
pub fn expand_components(
    document: &Document,
    scene_id: &str,
    options: &ExpandComponentsOptions<'_>,
) -> Result<Scene, AnimError> {
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| fail_component(format!("scene \"{scene_id}\" was not found.")))?;
    let scenes_by_id: HashMap<&str, &Scene> =
        document.scenes.iter().map(|s| (s.id.as_str(), s)).collect();
    let (used_layer_ids, used_animation_ids) = collect_used_ids(document);
    let scene_layers_by_id: HashMap<&str, &Layer> =
        scene.layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let read = Read::of(&scene.layers, &scene_layers_by_id);

    let mut ctx = MaterializeCtx {
        document,
        scenes_by_id,
        output_layers: Vec::with_capacity(scene.layers.len()),
        used_layer_ids,
        used_animation_ids,
        fresh_counter: 0,
        fresh_ids: options.fresh_ids,
        fonts: options.fonts,
    };

    // Layers that are saved stay in the scene, so its own bend goes on moving them.
    let bent = match options.fresh_ids {
        true => HashSet::new(),
        false => bend::bent_layers(scene),
    };
    for layer in &scene.layers {
        let own = (scene.time_bend.as_ref()).filter(|_| bent.contains(layer.id.as_str()));
        let mut time_bends: Vec<TimeBend> = own
            .map(|bend| bend::placed(bend, 0.0, 0))
            .into_iter()
            .collect();
        time_bends.extend(layer.time_bends.iter().cloned());
        let is_selected_component = layer.layer_type == LayerType::Component
            && options.selected_id.is_none_or(|sel| sel == layer.id);
        if !is_selected_component {
            let mut copied = layer.clone();
            copied.playback_windows = inherited_windows(layer, &scene_layers_by_id, &[], 0.0)?;
            copied.time_bends = time_bends;
            if !options.fresh_ids {
                copied.visible = effective_visibility(layer, &scene_layers_by_id, true)?;
                if !copied.visible && read.needs(layer, &scene_layers_by_id) {
                    mark(&mut copied, layer.visible);
                }
            }
            ctx.output_layers.push(copied);
            continue;
        }
        let inherited_visible = effective_visibility(layer, &scene_layers_by_id, true)?;
        let windows = inherited_windows(layer, &scene_layers_by_id, &[], 0.0)?;
        materialize_instance(
            layer,
            &mut ctx,
            InstanceFrame {
                owner_id: &layer.id,
                parent_id: layer.parent_id.clone(),
                parent_path: scene.id.clone(),
                outer_time_offset: 0.0,
                depth: 1,
                reference_stack: Vec::new(),
                inherited_visible,
                playback_windows: windows,
                time_bends,
                wrapper_id: None,
                wrapper_path: None,
                preserve_root_animations: true,
                overrides: layer.component_overrides.clone(),
                own_overrides: layer.component_overrides.clone(),
                component_path_prefix: String::new(),
                wrapper_overridden: false,
                needed: read.needs(layer, &scene_layers_by_id),
            },
        )?;
    }

    let mut drawn = scene.clone();
    if !options.camera {
        ctx.output_layers
            .retain(|l| l.layer_type != LayerType::Camera);
    }
    if !ctx.fresh_ids && is_reduced(scene) {
        for layer in &mut ctx.output_layers {
            hold_programs(&mut layer.animations);
        }
    }
    drawn.layers = ctx.output_layers;
    if let (Some(doc_shutter), None) = (document.shutter_angle, scene.shutter_angle) {
        drawn.shutter_angle = Some(doc_shutter);
    }
    Ok(drawn)
}

/// Creates a new component instance layer pointing at `source_scene`.
pub fn create_component_instance(
    source_scene: &Scene,
    id: impl Into<String>,
    start: f64,
) -> Result<Layer, AnimError> {
    assert_source_scene(source_scene)?;
    let mut layer = create_layer_with_id(LayerType::Component, id);
    layer.name = source_scene.name.clone();
    layer.width = source_scene.width;
    layer.height = source_scene.height;
    layer.component_scene_id = Some(source_scene.id.clone());
    layer.component_start = Some(start);
    layer.clip_content = true;
    Ok(layer)
}

/// Helper to read a string key from `layer.extra` (e.g., `componentOwnerId`).
pub fn component_meta_str<'a>(layer: &'a Layer, key: &str) -> Option<&'a str> {
    layer.extra.get(key).and_then(|v| v.as_str())
}

/// Helper to check whether `layer` is an expanded component background rectangle.
pub fn is_component_background(layer: &Layer) -> bool {
    layer
        .extra
        .get("componentBackground")
        .and_then(|v| v.as_bool())
        == Some(true)
}

/// Unused helper guard for JSON map conversion.
#[allow(dead_code)]
fn _empty_json_map() -> Map<String, Value> {
    Map::new()
}
