//! Animation tree editing, animation selection, compatibility & list validation, composed
//! animation grouping/ungrouping/duplicating/converting, entrance Show helpers, move partners,
//! and all animation operation handlers.

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_anim::{
    BACKGROUND_OWNER_ID, EffectKind, EvalContext, PROGRAM_EFFECT, StaggerItem, StaggerOrder,
    StaggerPart, animation_playback_length, animation_tree_entries, background_layer,
    create_effect_animation, definition_of, effect_definition, flatten_animations,
    normalize_preset, ordered_visibility_operations, preset_animation_for_frame,
    preset_animation_name, preset_values, preset_values_for_frame, resizable_sides,
    resolve_initial_animations, resolve_preset, shown_range, stagger_plan,
};
use kino_geom::{TimingContext, TimingCue, TimingSpan, resolve_at_value};
use kino_schema::{
    Animation, ComposedAnimation, Document, EasingSpec, KeepStill, Layer, LayerType, ResizeAnchor,
    Scene, SceneBend, SceneMove, VisibilityAnimation, is_valid_id, parse_document_value,
};
use kino_text::{FontRegistry, counter_text_problem};
use serde_json::{Map, Value};
use uuid::Uuid;

use crate::OpsError;
use crate::grouping::unlocked_layer_ids;
use crate::helpers::{HAND_DRAWN_EASING, draws_stroke};

/// The four animation composition operation types.
pub const ANIMATION_GROUP_OP_TYPES: &[&str] = &[
    "group_animations",
    "ungroup_animations",
    "duplicate_animations",
    "convert_to_actions",
];

pub fn is_animation_group_op(op_type: &str) -> bool {
    ANIMATION_GROUP_OP_TYPES.contains(&op_type)
}

// ---------------------------------------------------------------------------
// Animation tree traversal & transformation utilities
// ---------------------------------------------------------------------------

/// Collect all animation IDs recursively from a list of animations.
pub fn animation_tree_ids(animations: &[Animation]) -> Vec<String> {
    let mut ids = Vec::new();
    fn visit(list: &[Animation], ids: &mut Vec<String>) {
        for a in list {
            ids.push(a.id().to_string());
            if let Animation::Composed(c) = a {
                visit(&c.animations, ids);
            }
        }
    }
    visit(animations, &mut ids);
    ids
}

/// Replace animation IDs using `id_map` recursively.
pub fn map_animation_tree_ids(
    animations: &[Animation],
    id_map: &BTreeMap<String, String>,
) -> Vec<Animation> {
    map_animation_tree(animations, &|anim| {
        let new_id = id_map
            .get(anim.id())
            .cloned()
            .unwrap_or_else(|| anim.id().to_string());
        with_animation_id(anim, new_id)
    })
}

/// A copied layer stands on the copy of its ground when that was copied with it.
pub(crate) fn stand_on_copies(layer: &mut Layer, ids: &HashMap<String, String>) {
    if let Some(stand) = layer.stand.as_mut()
        && let Some(id) = ids.get(&stand.on)
    {
        stand.on = id.clone();
    }
}

/// The bent time of a scene whose layers were copied, for the copies.
pub(crate) fn bend_of_copies(bend: &mut SceneBend, ids: &HashMap<String, String>) {
    let named = (bend.only.iter_mut().flatten()).chain(&mut bend.keep);
    for id in named {
        if let Some(copy) = ids.get(id) {
            id.clone_from(copy);
        }
    }
}

/// Clone `animation` with fresh UUIDs for itself and every nested child.
pub fn fresh_animation_ids(animation: &Animation) -> Animation {
    let mut copy = with_animation_id(animation, Uuid::new_v4().to_string());
    if let Animation::Composed(ref mut c) = copy {
        c.animations = c.animations.iter().map(fresh_animation_ids).collect();
    }
    copy
}

fn with_animation_id(animation: &Animation, id: String) -> Animation {
    let mut copy = animation.clone();
    match &mut copy {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t.id = id,
        Animation::Hide(v) | Animation::Show(v) => v.id = id,
        Animation::ChangeText(t) => t.id = id,
        Animation::Counter(c) => c.id = id,
        Animation::Composed(c) => c.id = id,
        Animation::Effect(e) => e.id = id,
    }
    copy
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

fn set_animation_enabled(animation: &mut Animation, enabled: Option<bool>) {
    match animation {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => t.enabled = enabled,
        Animation::Hide(v) | Animation::Show(v) => v.enabled = enabled,
        Animation::ChangeText(t) => t.enabled = enabled,
        Animation::Counter(c) => c.enabled = enabled,
        Animation::Composed(c) => c.enabled = enabled,
        Animation::Effect(e) => e.enabled = enabled,
    }
}

/// Map every animation node in `animations` (children first, then parent).
pub fn map_animation_tree(
    animations: &[Animation],
    f: &dyn Fn(&Animation) -> Animation,
) -> Vec<Animation> {
    animations
        .iter()
        .map(|anim| match anim {
            Animation::Composed(c) => {
                let mut next = c.clone();
                next.animations = map_animation_tree(&c.animations, f);
                f(&Animation::Composed(next))
            }
            other => f(other),
        })
        .collect()
}

/// Edit (replace or delete by returning `None`) the animation matching `target_id` in `list`.
pub fn edit_animation_tree<F>(
    list: &[Animation],
    target_id: &str,
    mut edit: F,
) -> Result<Vec<Animation>, OpsError>
where
    F: FnMut(&Animation) -> Result<Option<Animation>, OpsError>,
{
    fn walk<F>(
        list: &[Animation],
        target_id: &str,
        edit: &mut F,
    ) -> Result<Vec<Animation>, OpsError>
    where
        F: FnMut(&Animation) -> Result<Option<Animation>, OpsError>,
    {
        let mut out = Vec::with_capacity(list.len());
        for item in list {
            if item.id() == target_id {
                if let Some(replaced) = edit(item)? {
                    out.push(replaced);
                }
            } else if let Animation::Composed(c) = item {
                let mut next = c.clone();
                next.animations = walk(&c.animations, target_id, edit)?;
                if !next.animations.is_empty() {
                    out.push(Animation::Composed(next));
                }
            } else {
                out.push(item.clone());
            }
        }
        Ok(out)
    }
    walk(list, target_id, &mut edit)
}

/// Minimum allowed scale factor so no timed leaf becomes shorter than 1 ms.
pub fn minimum_animation_scale(animation: &Animation) -> f64 {
    match animation {
        Animation::Composed(c) => c
            .animations
            .iter()
            .map(minimum_animation_scale)
            .fold(0.0_f64, f64::max),
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            if t.duration > 0.0 {
                0.001 / t.duration
            } else {
                0.0
            }
        }
        Animation::Counter(c) => {
            if c.duration > 0.0 {
                0.001 / c.duration
            } else {
                0.0
            }
        }
        Animation::Effect(e) if e.duration > 0.0 => 0.001 / e.duration,
        _ => 0.0,
    }
}

/// Scale start/duration/stagger times inside an animation tree by `factor`.
pub fn scale_animation_times(animation: &Animation, factor: f64, scale_start: bool) -> Animation {
    let round6 = |v: f64| (v * 1e6).round() / 1e6;
    let mut copy = animation.clone();
    if scale_start {
        let next_start = round6(copy.start() * factor);
        set_animation_start(&mut copy, next_start);
    }
    match &mut copy {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            t.duration = round6((t.duration * factor).max(0.001));
            if let Some(s) = t.stagger {
                t.stagger = Some(round6(s * factor));
            }
        }
        Animation::Counter(c) => {
            c.duration = round6((c.duration * factor).max(0.001));
        }
        Animation::Effect(e) => {
            e.duration = round6((e.duration * factor).max(0.001));
        }
        Animation::Composed(c) => {
            c.animations = c
                .animations
                .iter()
                .map(|child| scale_animation_times(child, factor, true))
                .collect();
        }
        _ => {}
    }
    copy
}

// ---------------------------------------------------------------------------
// Animation selection
// ---------------------------------------------------------------------------

/// All animation IDs across `layers` in timeline row order.
pub fn animation_order(layers: &[Layer]) -> Vec<String> {
    let mut out = Vec::new();
    for layer in layers {
        if let Ok(entries) = animation_tree_entries(&layer.animations, false, true) {
            for e in entries {
                out.push(e.animation.id().to_string());
            }
        }
    }
    out
}

/// Selected `(layer, animation)` entries in timeline order (excludes descendants of selected groups).
pub fn selected_animation_entries<'a>(
    layers: &'a [Layer],
    ids: &[String],
) -> Vec<(&'a Layer, Animation)> {
    let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let mut out = Vec::new();
    for layer in layers {
        if let Ok(entries) = animation_tree_entries(&layer.animations, false, true) {
            for e in entries {
                if wanted.contains(e.animation.id())
                    && !e.parents.iter().any(|p| wanted.contains(p.as_str()))
                {
                    out.push((layer, e.animation));
                }
            }
        }
    }
    out
}

// ---------------------------------------------------------------------------
// Validation checks
// ---------------------------------------------------------------------------

/// Check `enabled` value in `update_animation(s)` properties.
pub fn enabled_value_problem(properties: &Map<String, Value>, op_type: &str) -> Option<String> {
    if let Some(val) = properties.get("enabled")
        && !val.is_boolean()
    {
        return Some(format!("{op_type} enabled must be true or false."));
    }
    None
}

/// Validate that every scene background animation is a Color (`fill`-only) animation.
pub fn background_animation_problem(scene: &Scene) -> Option<String> {
    const MSG: &str = "a scene background can only have Color animations";
    let flat = flatten_animations(&scene.background_animations, false).ok()?;
    for anim in &flat {
        match anim {
            Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                let mut has_fill = false;
                for k in t.from.keys().chain(t.to.keys()) {
                    if k == "fill" {
                        has_fill = true;
                    } else {
                        return Some(MSG.to_string());
                    }
                }
                if !has_fill {
                    return Some(MSG.to_string());
                }
            }
            _ => return Some(MSG.to_string()),
        }
    }
    None
}

fn fill_layer_supports_color(layer_type: LayerType) -> bool {
    matches!(
        layer_type,
        LayerType::Rectangle
            | LayerType::Ellipse
            | LayerType::Star
            | LayerType::Path
            | LayerType::Text
            | LayerType::Group
    )
}

/// The call that makes the scene reach `start`, for a time past its end.
fn longer_scene(start: f64, scene_duration: f64) -> String {
    if start.is_finite() && start > scene_duration {
        format!(
            " Make the scene longer first: {{op:\"update_scene\", properties:{{duration:{start}}}}}."
        )
    } else {
        String::new()
    }
}

/// Check a single animation edit/addition against layer and scene rules.
pub fn animation_edit_problem(
    layer: &Layer,
    before: Option<&Animation>,
    after: &Animation,
    scene_duration: f64,
) -> Option<String> {
    // 1. Visibility ops must be within [0, scene_duration].
    if let Animation::Hide(v) | Animation::Show(v) = after {
        let changed = before.is_none_or(|b| (b.start() - v.start).abs() > 1e-12);
        if changed && (!v.start.is_finite() || v.start < 0.0 || v.start > scene_duration) {
            return Some(format!(
                "{} time {} s must be between 0 and the scene duration ({scene_duration} s).{}",
                if matches!(after, Animation::Hide(_)) {
                    "Hide"
                } else {
                    "Show"
                },
                v.start,
                longer_scene(v.start, scene_duration)
            ));
        }
    }
    // 2. Change text start must be within [0, scene_duration] and on a text layer.
    if let Animation::ChangeText(t) = after {
        if layer.layer_type != LayerType::Text {
            return Some("Change text can only be added to a text layer.".to_string());
        }
        let changed = before.is_none_or(|b| (b.start() - t.start).abs() > 1e-12);
        if changed && (!t.start.is_finite() || t.start < 0.0 || t.start > scene_duration) {
            return Some(format!(
                "Change text time {} s must be between 0 and the scene duration ({scene_duration} s).{}",
                t.start,
                longer_scene(t.start, scene_duration)
            ));
        }
    }
    // 3. Counter requires text layer with a parseable number.
    if let Animation::Counter(_) = after {
        if layer.layer_type != LayerType::Text {
            return Some("Counter can only be added to a text layer.".to_string());
        }
        if before.is_none()
            && let Some(prob) = counter_text_problem(&layer.text)
        {
            return Some(prob);
        }
    }
    // 4. Fill / Resize checks on timed animations.
    if let Animation::In(t) | Animation::Out(t) | Animation::Custom(t) = after {
        let has_fill = t.from.contains_key("fill") || t.to.contains_key("fill");
        let prev_fill_same = before.is_some_and(|b| match b {
            Animation::In(bt) | Animation::Out(bt) | Animation::Custom(bt) => {
                bt.from.get("fill") == t.from.get("fill") && bt.to.get("fill") == t.to.get("fill")
            }
            _ => false,
        });
        if has_fill && !prev_fill_same && !fill_layer_supports_color(layer.layer_type) {
            return Some(format!(
                "Color animations need a layer with a Fill; {} is a {} layer.",
                layer.name,
                layer.layer_type.as_str()
            ));
        }

        let has_w = t.from.contains_key("width") || t.to.contains_key("width");
        let has_h = t.from.contains_key("height") || t.to.contains_key("height");
        if has_w || has_h {
            let prev_size_same = before.is_some_and(|b| match b {
                Animation::In(bt) | Animation::Out(bt) | Animation::Custom(bt) => {
                    bt.from.get("width") == t.from.get("width")
                        && bt.to.get("width") == t.to.get("width")
                        && bt.from.get("height") == t.from.get("height")
                        && bt.to.get("height") == t.to.get("height")
                }
                _ => false,
            });
            if !prev_size_same {
                let (can_w, can_h) = resizable_sides(layer);
                if (has_w && !can_w) || (has_h && !can_h) {
                    return Some(format!(
                        "Resize animation cannot change width or height on {} ({}).",
                        layer.name,
                        layer.layer_type.as_str()
                    ));
                }
            }
        }
    }
    None
}

/// Validate all flattened animations on `layer` against `previous`.
pub fn animation_list_problem(
    layer: &Layer,
    previous: &[Animation],
    scene_duration: f64,
) -> Option<String> {
    let prev_flat = flatten_animations(previous, false).unwrap_or_default();
    let before_map: HashMap<&str, &Animation> = prev_flat.iter().map(|a| (a.id(), a)).collect();
    let cur_flat = flatten_animations(&layer.animations, false).unwrap_or_default();
    for anim in &cur_flat {
        if let Some(prob) = animation_edit_problem(
            layer,
            before_map.get(anim.id()).copied(),
            anim,
            scene_duration,
        ) {
            return Some(prob);
        }
    }
    None
}

/// Validate every layer's animations in `scene` against `previous_layers`.
pub fn scene_animation_problem(scene: &Scene, previous_layers: &[Layer]) -> Option<String> {
    let prev_map: HashMap<&str, &Layer> =
        previous_layers.iter().map(|l| (l.id.as_str(), l)).collect();
    for layer in &scene.layers {
        let prev_anims: &[Animation] = prev_map
            .get(layer.id.as_str())
            .filter(|p| p.layer_type == layer.layer_type)
            .map(|p| p.animations.as_slice())
            .unwrap_or(&[]);
        if let Some(prob) = animation_list_problem(layer, prev_anims, scene.duration) {
            return Some(prob);
        }
    }
    None
}

// ---------------------------------------------------------------------------
// Entrance hide & move partners
// ---------------------------------------------------------------------------

/// Build a Show operation beside a preset entrance that does not hide itself.
pub fn show_before_entrance(layer: &Layer, added: &Animation) -> Option<Animation> {
    let Animation::In(t) = added else {
        return None;
    };
    t.preset.as_ref()?;
    if t.discrete.is_some() || !t.start.is_finite() || t.start <= 0.0 {
        return None;
    }
    let hides_itself = t.from.get("opacity").and_then(Value::as_f64) == Some(0.0)
        || t.from.contains_key("reveal")
        || t.from.contains_key("effectPreset");
    if hides_itself {
        return None;
    }
    if !ordered_visibility_operations(&layer.animations).is_empty() {
        return None;
    }
    Some(Animation::Show(VisibilityAnimation {
        id: Uuid::new_v4().to_string(),
        name: "Show".to_string(),
        start: t.start,
        enabled: None,
        extra: BTreeMap::new(),
    }))
}

/// Move or remove the single Show paired with a preset entrance when the entrance moves or is deleted.
pub fn follow_entrance(
    list: &[Animation],
    before: &Animation,
    after: Option<&Animation>,
) -> Vec<Animation> {
    let Animation::In(bt) = before else {
        return list.to_vec();
    };
    if bt.preset.is_none() {
        return list.to_vec();
    }
    if let Some(a) = after
        && (a.start() - bt.start).abs() < 1e-12
    {
        return list.to_vec();
    }
    let vis = ordered_visibility_operations(list);
    if vis.len() != 1 || !vis[0].is_show || (vis[0].start - bt.start).abs() > 1e-6 {
        return list.to_vec();
    }
    let Some(show_idx) = list
        .iter()
        .position(|item| matches!(item, Animation::Show(_)))
    else {
        return list.to_vec();
    };
    let keep_start = after.map(Animation::start).filter(|&s| s > 0.0);
    match keep_start {
        None => list
            .iter()
            .enumerate()
            .filter(|(i, _)| *i != show_idx)
            .map(|(_, a)| a.clone())
            .collect(),
        Some(new_start) => list
            .iter()
            .enumerate()
            .map(|(i, a)| {
                if i == show_idx {
                    let mut c = a.clone();
                    set_animation_start(&mut c, new_start);
                    c
                } else {
                    a.clone()
                }
            })
            .collect(),
    }
}

/// Return partner animations made by the same move on `layer`.
pub fn animation_partners(
    layer: &Layer,
    animation: &Animation,
    moves: Option<&[SceneMove]>,
) -> Vec<Animation> {
    let id = animation.id();
    let prefix: Option<String> =
        if layer.move_ref.is_some() && id.starts_with(&format!("{}.", layer.id)) {
            Some(format!("{}.", layer.id))
        } else if let Some((inst, rest)) = id.split_once('.') {
            let recorded = moves.is_some_and(|ms| ms.iter().any(|m| m.id == inst));
            if recorded {
                rest.split_once('-')
                    .map(|(role, _)| format!("{inst}.{role}-"))
            } else {
                None
            }
        } else {
            None
        };
    let Some(pref) = prefix else {
        return Vec::new();
    };
    flatten_animations(&layer.animations, false)
        .unwrap_or_default()
        .into_iter()
        .filter(|a| a.id() != id && a.id().starts_with(&pref))
        .collect()
}

// ---------------------------------------------------------------------------
// Preset -> independent custom actions
// ---------------------------------------------------------------------------

struct ActionFamily {
    name: &'static str,
    keys: &'static [&'static str],
    metadata: &'static [&'static str],
}

const ACTION_FAMILIES: &[ActionFamily] = &[
    ActionFamily {
        name: "Opacity",
        keys: &["opacity"],
        metadata: &["discrete"],
    },
    ActionFamily {
        name: "Layer Blur",
        keys: &["blur"],
        metadata: &[],
    },
    ActionFamily {
        name: "Move",
        keys: &["x", "y"],
        metadata: &["motionPath"],
    },
    ActionFamily {
        name: "Scale",
        keys: &["scaleX", "scaleY"],
        metadata: &[],
    },
    ActionFamily {
        name: "Rotate",
        keys: &["rotation"],
        metadata: &[],
    },
    ActionFamily {
        name: "Fill",
        keys: &["fill"],
        metadata: &[],
    },
    ActionFamily {
        name: "Shadow",
        keys: &["shadow"],
        metadata: &["shadowChannels"],
    },
    ActionFamily {
        name: "Resize",
        keys: &["width", "height"],
        metadata: &["anchor"],
    },
    ActionFamily {
        name: "Stroke",
        keys: &["stroke", "strokeWidth"],
        metadata: &[],
    },
    ActionFamily {
        name: "Reveal",
        keys: &["reveal"],
        metadata: &[],
    },
    ActionFamily {
        name: "Morph",
        keys: &["path"],
        metadata: &[],
    },
    ActionFamily {
        name: "Corner Radius",
        keys: &["radius", "cornerRadii"],
        metadata: &[],
    },
    ActionFamily {
        name: "Arc",
        keys: &["donut", "sweep", "startAngle"],
        metadata: &[],
    },
    ActionFamily {
        name: "Star",
        keys: &["spikes", "starThickness"],
        metadata: &[],
    },
];

/// Split a stored non-text preset animation into independent action animations.
pub fn preset_actions(layer: &Layer, animation: &Animation) -> Result<Vec<Animation>, OpsError> {
    if layer.layer_type == LayerType::Text {
        return Err(OpsError::Operation(
            "Text animation presets cannot be converted to actions.".to_string(),
        ));
    }
    if layer.layer_type == LayerType::Audio {
        return Err(OpsError::Operation(
            "Audio layers cannot be converted to animation actions.".to_string(),
        ));
    }
    let (kind_str, timed) = match animation {
        Animation::In(t) => ("in", t),
        Animation::Out(t) => ("out", t),
        Animation::Custom(t) => ("custom", t),
        _ => {
            return Err(OpsError::Operation(
                "Only timed animation presets can be converted to actions.".to_string(),
            ));
        }
    };
    let Some(ref raw_preset) = timed.preset else {
        return Err(OpsError::Operation(
            "Only preset animations can be converted to actions.".to_string(),
        ));
    };
    let preset = normalize_preset(raw_preset).map_err(|e| OpsError::Operation(e.to_string()))?;
    if preset.text == Some(true) || preset.id == "custom-text" {
        return Err(OpsError::Operation(
            "Text animation presets cannot be converted to actions.".to_string(),
        ));
    }
    if kind_str != preset.mode {
        return Err(OpsError::Operation(
            "The preset mode and animation kind do not match.".to_string(),
        ));
    }
    let keys: HashSet<&str> = timed
        .from
        .keys()
        .chain(timed.to.keys())
        .map(String::as_str)
        .collect();
    if keys.is_empty() {
        return Err(OpsError::Operation(
            "The preset does not contain any action values.".to_string(),
        ));
    }
    for k in &keys {
        if !ACTION_FAMILIES.iter().any(|f| f.keys.contains(k)) {
            return Err(OpsError::Operation(format!(
                "The {k} property cannot be converted to an action."
            )));
        }
    }

    let mut members = Vec::new();
    for family in ACTION_FAMILIES {
        if !family.keys.iter().any(|k| keys.contains(k)) {
            continue;
        }
        let mut m = timed.clone();
        m.id = format!("preset-action-{}", Uuid::new_v4());
        m.name = family.name.to_string();
        m.start = 0.0;
        m.preset = None;
        m.from = family
            .keys
            .iter()
            .filter_map(|&k| timed.from.get(k).map(|v| (k.to_string(), v.clone())))
            .collect();
        m.to = family
            .keys
            .iter()
            .filter_map(|&k| timed.to.get(k).map(|v| (k.to_string(), v.clone())))
            .collect();
        if !family.metadata.contains(&"discrete") {
            m.discrete = None;
        }
        if !family.metadata.contains(&"anchor") {
            m.anchor = None;
        }
        if !family.metadata.contains(&"shadowChannels") {
            m.shadow_channels = None;
        }
        if !family.metadata.contains(&"motionPath") {
            m.motion_path = None;
        }
        let wrapped = match animation {
            Animation::In(_) => Animation::In(m),
            Animation::Out(_) => Animation::Out(m),
            Animation::Custom(_) => Animation::Custom(m),
            _ => unreachable!(),
        };
        members.push(wrapped);
    }
    Ok(members)
}

// ---------------------------------------------------------------------------
// Composed animation ops
// ---------------------------------------------------------------------------

struct OwnerEntry {
    owner_id: String,
    layer: Layer,
    animation: Animation,
    stored: Animation,
    parents: Vec<String>,
}

fn scene_animation_owners(scene: &Scene) -> Vec<(String, Layer)> {
    let mut owners: Vec<(String, Layer)> = scene
        .layers
        .iter()
        .map(|l| (l.id.clone(), l.clone()))
        .collect();
    owners.push((BACKGROUND_OWNER_ID.to_string(), background_layer(scene)));
    owners
}

fn animation_list_of<'a>(scene: &'a Scene, owner_id: &str) -> &'a [Animation] {
    if owner_id == BACKGROUND_OWNER_ID {
        return &scene.background_animations;
    }
    scene
        .layers
        .iter()
        .find(|l| l.id == owner_id)
        .map(|l| l.animations.as_slice())
        .unwrap_or(&[])
}

fn set_animation_list(
    scene: &mut Scene,
    owner_id: &str,
    list: Vec<Animation>,
) -> Result<(), OpsError> {
    if owner_id == BACKGROUND_OWNER_ID {
        scene.background_animations = list;
        return Ok(());
    }
    let layer = scene
        .layers
        .iter_mut()
        .find(|l| l.id == owner_id)
        .ok_or_else(|| OpsError::Operation(format!("Animation owner {owner_id} was not found.")))?;
    layer.animations = list;
    Ok(())
}

fn collect_composition_context(
    document: &Document,
    scene_id: &str,
    ids: &[String],
) -> Result<(Scene, Vec<OwnerEntry>), OpsError> {
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation("The scene was not found.".to_string()))?
        .clone();
    let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
    let owners = scene_animation_owners(&scene);

    let mut available: HashSet<String> = HashSet::new();
    let mut entries: Vec<OwnerEntry> = Vec::new();
    for (owner_id, layer) in &owners {
        let tree = animation_tree_entries(&layer.animations, false, true)
            .map_err(|e| OpsError::Operation(e.to_string()))?;
        for e in tree {
            available.insert(e.animation.id().to_string());
            if wanted.contains(e.animation.id())
                && !e.parents.iter().any(|p| wanted.contains(p.as_str()))
            {
                entries.push(OwnerEntry {
                    owner_id: owner_id.clone(),
                    layer: layer.clone(),
                    animation: e.animation,
                    stored: e.stored,
                    parents: e.parents,
                });
            }
        }
    }
    if ids.iter().any(|id| !available.contains(id)) {
        return Err(OpsError::Operation(
            "An animation in the selection was not found.".to_string(),
        ));
    }
    if entries.is_empty() {
        return Err(OpsError::Operation(
            "Select animations in the Timeline first.".to_string(),
        ));
    }
    let layer_ids: Vec<String> = entries.iter().map(|e| e.owner_id.clone()).collect();
    let unlocked: HashSet<String> = unlocked_layer_ids(&scene.layers, &layer_ids)
        .into_iter()
        .collect();
    if entries
        .iter()
        .any(|e| !e.owner_id.starts_with('#') && !unlocked.contains(&e.owner_id))
    {
        return Err(OpsError::Operation(
            "Unlock the layers before editing their animations.".to_string(),
        ));
    }
    Ok((scene, entries))
}

fn finish_composition(
    document: &Document,
    scene: Scene,
    animation_ids: Vec<String>,
) -> Result<(Document, Vec<String>), OpsError> {
    let prev = document.scenes.iter().find(|s| s.id == scene.id);
    if let Some(prob) = background_animation_problem(&scene).or_else(|| {
        scene_animation_problem(&scene, prev.map(|s| s.layers.as_slice()).unwrap_or(&[]))
    }) {
        return Err(OpsError::Operation(prob));
    }
    let mut next = document.clone();
    if let Some(slot) = next.scenes.iter_mut().find(|s| s.id == scene.id) {
        *slot = scene;
    }
    let validated = parse_document_value(
        serde_json::to_value(&next).map_err(|e| OpsError::Operation(e.to_string()))?,
    )?;
    Ok((validated, animation_ids))
}

/// Group sibling animations on one layer into a `composed` animation (`composeAnimations`).
pub fn compose_animations(
    document: &Document,
    scene_id: &str,
    ids: &[String],
    name: Option<&str>,
) -> Result<(Document, Vec<String>), OpsError> {
    let (mut scene, entries) = collect_composition_context(document, scene_id, ids)?;
    if entries.len() < 2 {
        return Err(OpsError::Operation(
            "Select at least two animations to group.".to_string(),
        ));
    }
    let owner_ids: HashSet<&str> = entries.iter().map(|e| e.owner_id.as_str()).collect();
    if owner_ids.len() != 1 {
        return Err(OpsError::Operation(
            "Animation groups need animations from the same layer.".to_string(),
        ));
    }
    let parent_paths: HashSet<String> = entries.iter().map(|e| e.parents.join("/")).collect();
    if parent_paths.len() != 1 {
        return Err(OpsError::Operation(
            "Select animations in the same animation group.".to_string(),
        ));
    }

    let start = entries
        .iter()
        .map(|e| e.animation.start())
        .fold(f64::INFINITY, f64::min);
    let group_id = Uuid::new_v4().to_string();
    let children: Vec<Animation> = entries
        .iter()
        .map(|e| {
            let mut c = e.stored.clone();
            set_animation_start(&mut c, e.animation.start() - start);
            c
        })
        .collect();
    let group_template = ComposedAnimation {
        id: group_id.clone(),
        name: name.unwrap_or("Composed").to_string(),
        start,
        animations: children,
        enabled: None,
        extra: BTreeMap::new(),
    };
    let selected: HashSet<&str> = entries.iter().map(|e| e.animation.id()).collect();

    fn replace(
        list: &[Animation],
        offset: f64,
        selected: &HashSet<&str>,
        group_template: &ComposedAnimation,
    ) -> Vec<Animation> {
        let mut inserted = false;
        let mut out = Vec::new();
        for item in list {
            if selected.contains(item.id()) {
                if !inserted {
                    inserted = true;
                    let mut g = group_template.clone();
                    g.start -= offset;
                    out.push(Animation::Composed(g));
                }
            } else if let Animation::Composed(c) = item {
                let mut nc = c.clone();
                nc.animations = replace(&c.animations, offset + c.start, selected, group_template);
                out.push(Animation::Composed(nc));
            } else {
                out.push(item.clone());
            }
        }
        out
    }

    let owner_id = &entries[0].owner_id;
    let orig_list = animation_list_of(&scene, owner_id).to_vec();
    let new_list = replace(&orig_list, 0.0, &selected, &group_template);

    let exec_order = |anims: &[Animation]| -> String {
        let flat = flatten_animations(anims, false).unwrap_or_default();
        let mut indexed: Vec<(f64, usize, String)> = flat
            .into_iter()
            .enumerate()
            .map(|(i, a)| (a.start(), i, a.id().to_string()))
            .collect();
        indexed.sort_by(|a, b| {
            a.0.partial_cmp(&b.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.cmp(&b.1))
        });
        indexed
            .into_iter()
            .map(|(_, _, id)| id)
            .collect::<Vec<_>>()
            .join("/")
    };
    if exec_order(&new_list) != exec_order(&orig_list) {
        return Err(OpsError::Operation(
            "These simultaneous animations would change order when grouped. Select the intervening animations as well."
                .to_string(),
        ));
    }

    set_animation_list(&mut scene, owner_id, new_list)?;
    finish_composition(document, scene, vec![group_id])
}

/// Ungroup one or more Composed animation groups (`ungroupAnimations`).
pub fn ungroup_animations(
    document: &Document,
    scene_id: &str,
    ids: &[String],
) -> Result<(Document, Vec<String>), OpsError> {
    let (mut scene, entries) = collect_composition_context(document, scene_id, ids)?;
    if entries
        .iter()
        .any(|e| !matches!(e.animation, Animation::Composed(_)))
    {
        return Err(OpsError::Operation(
            "Select Composed animation groups to ungroup.".to_string(),
        ));
    }
    let wanted: HashSet<String> = entries
        .iter()
        .map(|e| e.animation.id().to_string())
        .collect();
    let mut selected = Vec::new();

    fn ungroup(
        list: &[Animation],
        wanted: &HashSet<String>,
        selected: &mut Vec<String>,
    ) -> Vec<Animation> {
        let mut out = Vec::new();
        for item in list {
            if wanted.contains(item.id()) {
                if let Animation::Composed(c) = item {
                    for child in &c.animations {
                        let mut nc = child.clone();
                        let next_start = nc.start() + c.start;
                        set_animation_start(&mut nc, next_start);
                        if c.enabled == Some(false) {
                            set_animation_enabled(&mut nc, Some(false));
                        }
                        selected.push(nc.id().to_string());
                        out.push(nc);
                    }
                }
            } else if let Animation::Composed(c) = item {
                let mut nc = c.clone();
                nc.animations = ungroup(&c.animations, wanted, selected);
                out.push(Animation::Composed(nc));
            } else {
                out.push(item.clone());
            }
        }
        out
    }

    let owner_ids: Vec<String> = {
        let mut seen = HashSet::new();
        entries
            .iter()
            .filter(|e| seen.insert(e.owner_id.clone()))
            .map(|e| e.owner_id.clone())
            .collect()
    };
    for owner_id in owner_ids {
        let list = animation_list_of(&scene, &owner_id).to_vec();
        let next = ungroup(&list, &wanted, &mut selected);
        set_animation_list(&mut scene, &owner_id, next)?;
    }
    finish_composition(document, scene, selected)
}

/// Duplicate selected animations in place with fresh IDs (`duplicateAnimations`).
pub fn duplicate_animations(
    document: &Document,
    scene_id: &str,
    ids: &[String],
) -> Result<(Document, Vec<String>), OpsError> {
    let (mut scene, entries) = collect_composition_context(document, scene_id, ids)?;
    let wanted: HashSet<String> = entries
        .iter()
        .map(|e| e.animation.id().to_string())
        .collect();
    let mut selected = Vec::new();

    fn dup(
        list: &[Animation],
        wanted: &HashSet<String>,
        selected: &mut Vec<String>,
    ) -> Vec<Animation> {
        let mut out = Vec::new();
        for item in list {
            if wanted.contains(item.id()) {
                let copy = fresh_animation_ids(item);
                selected.push(copy.id().to_string());
                out.push(item.clone());
                out.push(copy);
            } else if let Animation::Composed(c) = item {
                let mut nc = c.clone();
                nc.animations = dup(&c.animations, wanted, selected);
                out.push(Animation::Composed(nc));
            } else {
                out.push(item.clone());
            }
        }
        out
    }

    let owner_ids: Vec<String> = {
        let mut seen = HashSet::new();
        entries
            .iter()
            .filter(|e| seen.insert(e.owner_id.clone()))
            .map(|e| e.owner_id.clone())
            .collect()
    };
    for owner_id in owner_ids {
        let list = animation_list_of(&scene, &owner_id).to_vec();
        let next = dup(&list, &wanted, &mut selected);
        set_animation_list(&mut scene, &owner_id, next)?;
    }
    finish_composition(document, scene, selected)
}

/// Convert selected preset animations into Composed groups of independent custom actions (`convertSceneAnimations`).
pub fn convert_scene_animations(
    document: &Document,
    scene_id: &str,
    ids: &[String],
) -> Result<(Document, Vec<String>), OpsError> {
    let (mut scene, entries) = collect_composition_context(document, scene_id, ids)?;
    let mut converted_ids = Vec::new();
    for entry in &entries {
        let mut enabled_anim = entry.animation.clone();
        set_animation_enabled(&mut enabled_anim, None);
        let actions = preset_actions(&entry.layer, &enabled_anim)?;
        let group = Animation::Composed(ComposedAnimation {
            id: entry.animation.id().to_string(),
            name: entry.animation.name().to_string(),
            start: entry.animation.start(),
            animations: actions,
            enabled: if !entry.stored.is_enabled() {
                Some(false)
            } else {
                None
            },
            extra: BTreeMap::new(),
        });
        let list = animation_list_of(&scene, &entry.owner_id).to_vec();
        let edited = edit_animation_tree(&list, entry.animation.id(), |_| Ok(Some(group.clone())))?;
        set_animation_list(&mut scene, &entry.owner_id, edited)?;
        converted_ids.push(entry.animation.id().to_string());
    }
    finish_composition(document, scene, converted_ids)
}

/// Resize a Composed animation group proportionally to `duration` (`resizeComposedAnimation`).
pub fn resize_composed_animation(
    layer: &Layer,
    animation: &Animation,
    duration: f64,
    fonts: Option<&FontRegistry>,
) -> Result<Animation, OpsError> {
    let length = animation_playback_length(layer, animation, fonts)
        .map_err(|e| OpsError::Operation(e.to_string()))?;
    if !duration.is_finite() || duration <= 0.0 || !length.is_finite() || length <= 0.0 {
        return Err(OpsError::Operation(
            "A group duration must be a positive number.".to_string(),
        ));
    }
    let factor = duration / length;
    if factor + 1e-10 < minimum_animation_scale(animation) {
        return Err(OpsError::Operation(
            "Group members cannot be shorter than 1 millisecond.".to_string(),
        ));
    }
    Ok(scale_animation_times(animation, factor, false))
}

// ---------------------------------------------------------------------------
// Scene animation editing
// ---------------------------------------------------------------------------

/// One animation patch entry for `edit_scene_animations`.
#[derive(Debug, Clone)]
pub struct AnimationEditChange {
    pub layer_id: String,
    pub animation_id: String,
    pub patch: Map<String, Value>,
}

fn apply_patch_to_animation(
    item: &Animation,
    patch: &Map<String, Value>,
    owner: &Layer,
    fonts: Option<&FontRegistry>,
) -> Result<Animation, OpsError> {
    let mut working = item.clone();
    if matches!(working, Animation::Composed(_)) {
        let mut rest = patch.clone();
        if let Some(dur_val) = rest.remove("duration") {
            let dur = dur_val.as_f64().ok_or_else(|| {
                OpsError::Operation("A group duration must be a positive number.".to_string())
            })?;
            working = resize_composed_animation(owner, &working, dur, fonts)?;
        }
        let mut val =
            serde_json::to_value(&working).map_err(|e| OpsError::Operation(e.to_string()))?;
        if let Some(obj) = val.as_object_mut() {
            for (k, v) in rest {
                if v.is_null() {
                    obj.remove(&k);
                } else {
                    obj.insert(k, v);
                }
            }
        }
        return serde_json::from_value(val).map_err(|e| OpsError::Operation(e.to_string()));
    }

    // Patch preset parameters if present.
    let mut patch_map = patch.clone();
    if let Animation::Effect(effect) = &mut working {
        crate::programs::patch(effect, owner, &mut patch_map)?;
    }
    if let Some(params_val) = patch_map.remove("parameters")
        && let (Animation::In(t) | Animation::Out(t) | Animation::Custom(t), Some(params_obj)) =
            (&mut working, params_val.as_object())
        && let Some(ref mut preset) = t.preset
    {
        for (k, v) in params_obj {
            preset.parameters.insert(k.clone(), v.clone());
        }
        if let Ok(norm) = normalize_preset(preset)
            && let Ok(generated) = preset_values(&norm, owner)
        {
            t.from = generated.from;
            t.to = generated.to;
            *preset = norm;
        }
    }

    let mut val = serde_json::to_value(&working).map_err(|e| OpsError::Operation(e.to_string()))?;
    if let Some(obj) = val.as_object_mut() {
        for (k, v) in patch_map {
            if k == "id" {
                continue;
            }
            if v.is_null() && k != "from" && k != "to" {
                obj.remove(&k);
            } else {
                obj.insert(k, v);
            }
        }
    }
    serde_json::from_value(val).map_err(|e| OpsError::Operation(e.to_string()))
}

/// Apply one or more animation patches inside `scene_id` atomically.
pub fn edit_scene_animations(
    document: &Document,
    scene_id: &str,
    changes: &[AnimationEditChange],
    fonts: Option<&FontRegistry>,
) -> Result<Option<Document>, OpsError> {
    let Some(orig_scene) = document.scenes.iter().find(|s| s.id == scene_id) else {
        return Ok(None);
    };
    let mut next_scene = orig_scene.clone();
    let mut touched = false;

    for change in changes {
        let list = animation_list_of(&next_scene, &change.layer_id).to_vec();
        let exists = animation_tree_entries(&list, false, true)
            .map(|e| e.iter().any(|x| x.animation.id() == change.animation_id))
            .unwrap_or(false);
        if !exists {
            continue;
        }
        let owner = if change.layer_id == BACKGROUND_OWNER_ID {
            background_layer(&next_scene)
        } else {
            next_scene
                .layers
                .iter()
                .find(|l| l.id == change.layer_id)
                .cloned()
                .unwrap()
        };
        let mut before: Option<Animation> = None;
        let mut after: Option<Animation> = None;
        // A start in words ("layer+0.4", "after:title", "cue:drop"), as add_animation takes it.
        let mut patch = change.patch.clone();
        if let Some(raw) = patch.get("start").filter(|v| v.is_string()).cloned() {
            let start = match start_from_layer(Some(&raw), &owner, next_scene.duration) {
                Some(start) => start,
                None => {
                    resolve_start_value(Some(&raw), &build_timing_context(document, &next_scene))?
                }
            };
            patch.insert("start".to_string(), Value::from(start));
        }
        let edited = edit_animation_tree(&list, &change.animation_id, |item| {
            before = Some(item.clone());
            let updated = apply_patch_to_animation(item, &patch, &owner, fonts)?;
            after = Some(updated.clone());
            Ok(Some(updated))
        })?;
        let final_list = match (before.as_ref(), after.as_ref()) {
            (Some(b), Some(a)) => follow_entrance(&edited, b, Some(a)),
            _ => edited,
        };
        set_animation_list(&mut next_scene, &change.layer_id, final_list)?;
        touched = true;
    }

    if !touched {
        return Ok(None);
    }
    if let Some(prob) = background_animation_problem(&next_scene)
        .or_else(|| scene_animation_problem(&next_scene, &orig_scene.layers))
    {
        return Err(OpsError::Operation(prob));
    }
    let mut next_doc = document.clone();
    if let Some(slot) = next_doc.scenes.iter_mut().find(|s| s.id == scene_id) {
        *slot = next_scene;
    }
    let validated = parse_document_value(
        serde_json::to_value(&next_doc).map_err(|e| OpsError::Operation(e.to_string()))?,
    )?;
    Ok(Some(validated))
}

// ---------------------------------------------------------------------------
// Operation handlers
// ---------------------------------------------------------------------------

const PIVOT_KEYS: &[&str] = &["rotation", "scaleX", "scaleY", "skewX", "skewY"];
const UNIT_FIELDS: &[&str] = &[
    "unit",
    "stagger",
    "order",
    "orderSeed",
    "smoothing",
    "smoothingIntensity",
    "range",
];
const OPTIONAL_ANIMATION_FIELDS: &[&str] = &[
    "motionPath",
    "shadowChannels",
    "fromCurrent",
    "textAnchor",
    "textClip",
    "behavior",
    "duration",
    "keepStill",
    "fill",
    "peak",
    "return",
];

fn resize_anchor_uv(id: &str) -> Option<(f64, f64)> {
    match id {
        "center" => Some((0.5, 0.5)),
        "top-left" => Some((0.0, 0.0)),
        "top" => Some((0.5, 0.0)),
        "top-right" => Some((1.0, 0.0)),
        "right" => Some((1.0, 0.5)),
        "bottom-right" => Some((1.0, 1.0)),
        "bottom" => Some((0.5, 1.0)),
        "bottom-left" => Some((0.0, 1.0)),
        "left" => Some((0.0, 0.5)),
        _ => None,
    }
}

fn parse_resize_anchor(id: &str) -> Option<ResizeAnchor> {
    match id {
        "center" => Some(ResizeAnchor::Center),
        "top-left" => Some(ResizeAnchor::TopLeft),
        "top" => Some(ResizeAnchor::Top),
        "top-right" => Some(ResizeAnchor::TopRight),
        "right" => Some(ResizeAnchor::Right),
        "bottom-right" => Some(ResizeAnchor::BottomRight),
        "bottom" => Some(ResizeAnchor::Bottom),
        "bottom-left" => Some(ResizeAnchor::BottomLeft),
        "left" => Some(ResizeAnchor::Left),
        _ => None,
    }
}

fn operation_animation_ids(
    op: &Map<String, Value>,
    op_type: &str,
) -> Result<Vec<String>, OpsError> {
    let arr = op
        .get("animationIds")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            OpsError::Operation(format!(
                "{op_type} needs animationIds: an array of 1 to 5000 animation IDs."
            ))
        })?;
    if arr.is_empty() || arr.len() > 5000 {
        return Err(OpsError::Operation(format!(
            "{op_type} needs animationIds: an array of 1 to 5000 animation IDs."
        )));
    }
    let mut ids = Vec::with_capacity(arr.len());
    let mut seen = HashSet::new();
    for item in arr {
        let Some(id) = item.as_str().filter(|s| is_valid_id(s)) else {
            return Err(OpsError::Operation(format!(
                "{op_type} needs animationIds: an array of 1 to 5000 animation IDs."
            )));
        };
        if !seen.insert(id) {
            return Err(OpsError::Operation(format!(
                "{op_type} lists an animation more than once."
            )));
        }
        ids.push(id.to_string());
    }
    Ok(ids)
}

fn assert_scene_animation_ids(
    scene: &Scene,
    ids: &[String],
    op_type: &str,
) -> Result<(), OpsError> {
    let mut available = HashSet::new();
    for (_, owner) in scene_animation_owners(scene) {
        if let Ok(entries) = animation_tree_entries(&owner.animations, false, true) {
            for e in entries {
                available.insert(e.animation.id().to_string());
            }
        }
    }
    for id in ids {
        if !available.contains(id) {
            return Err(OpsError::Operation(format!(
                "{op_type} animation {id} was not found in scene {}.",
                scene.id
            )));
        }
    }
    Ok(())
}

fn assert_no_ancestor_animation_selection(
    scene: &Scene,
    ids: &[String],
    op_type: &str,
) -> Result<(), OpsError> {
    let wanted: HashSet<&str> = ids.iter().map(String::as_str).collect();
    for (_, owner) in scene_animation_owners(scene) {
        if let Ok(entries) = animation_tree_entries(&owner.animations, false, true) {
            for e in entries {
                if wanted.contains(e.animation.id())
                    && e.parents.iter().any(|p| wanted.contains(p.as_str()))
                {
                    return Err(OpsError::Operation(format!(
                        "{op_type} cannot select a Composed group together with one of its members."
                    )));
                }
            }
        }
    }
    Ok(())
}

fn operation_animation_name(val: Option<&Value>, op_type: &str) -> Result<String, OpsError> {
    let s = val.and_then(Value::as_str).ok_or_else(|| {
        OpsError::Operation(format!(
            "{op_type} name must be text of 1 to 256 characters."
        ))
    })?;
    if s.trim().is_empty() || s.chars().count() > 256 {
        return Err(OpsError::Operation(format!(
            "{op_type} name must be text of 1 to 256 characters."
        )));
    }
    Ok(s.to_string())
}

/// Execute `group_animations`, `ungroup_animations`, `duplicate_animations`, or `convert_to_actions`.
pub fn apply_animation_group_op(
    document: &mut Document,
    scene_id: &str,
    op_type: &str,
    op: &Map<String, Value>,
) -> Result<(), OpsError> {
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?
        .clone();
    let ids = operation_animation_ids(op, op_type)?;
    assert_scene_animation_ids(&scene, &ids, op_type)?;
    assert_no_ancestor_animation_selection(&scene, &ids, op_type)?;

    let (next_doc, _) = match op_type {
        "group_animations" => {
            let name = match op.get("name") {
                Some(v) => Some(operation_animation_name(Some(v), "group_animations")?),
                None => None,
            };
            compose_animations(document, scene_id, &ids, name.as_deref())?
        }
        "ungroup_animations" => ungroup_animations(document, scene_id, &ids)?,
        "duplicate_animations" => duplicate_animations(document, scene_id, &ids)?,
        "convert_to_actions" => convert_scene_animations(document, scene_id, &ids)?,
        other => {
            return Err(OpsError::Operation(format!(
                "Unsupported animation group operation: {other}"
            )));
        }
    };
    document.scenes = next_doc.scenes;
    Ok(())
}

/// Execute `rename_animation`.
pub fn rename_scene_animation(
    document: &mut Document,
    scene_id: &str,
    op: &Map<String, Value>,
    fonts: Option<&FontRegistry>,
) -> Result<(), OpsError> {
    let layer_id_filter = match op.get("layerId") {
        None => None,
        Some(v) => {
            let s = v.as_str().filter(|s| !s.is_empty()).ok_or_else(|| {
                OpsError::Operation(
                    "rename_animation layerId must be the owner layer ID when provided."
                        .to_string(),
                )
            })?;
            Some(s)
        }
    };
    let anim_id = op
        .get("animationId")
        .and_then(Value::as_str)
        .filter(|s| is_valid_id(s))
        .ok_or_else(|| {
            OpsError::Operation(
                "rename_animation needs animationId: a valid animation ID.".to_string(),
            )
        })?;
    let name = operation_animation_name(op.get("name"), "rename_animation")?;
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;

    let mut targets = Vec::new();
    for (owner_id, owner) in scene_animation_owners(scene) {
        if layer_id_filter.is_some_and(|lid| lid != owner_id) {
            continue;
        }
        if let Ok(entries) = animation_tree_entries(&owner.animations, false, true) {
            for e in entries {
                if e.animation.id() == anim_id {
                    let mut patch = Map::new();
                    patch.insert("name".to_string(), Value::String(name.clone()));
                    targets.push(AnimationEditChange {
                        layer_id: owner_id.clone(),
                        animation_id: anim_id.to_string(),
                        patch,
                    });
                }
            }
        }
    }
    if targets.is_empty() {
        let on = layer_id_filter
            .map(|lid| format!(" on layer {lid}"))
            .unwrap_or_default();
        return Err(OpsError::Operation(format!(
            "Animation {anim_id} was not found{on}."
        )));
    }
    let next = edit_scene_animations(document, scene_id, &targets, fonts)?
        .ok_or_else(|| OpsError::Operation(format!("Animation {anim_id} was not found.")))?;
    document.scenes = next.scenes;
    Ok(())
}

/// Execute `update_animations`.
pub fn update_scene_animations(
    document: &mut Document,
    scene_id: &str,
    op: &Map<String, Value>,
    fonts: Option<&FontRegistry>,
) -> Result<(), OpsError> {
    let raw_ids = op
        .get("animationIds")
        .and_then(Value::as_array)
        .ok_or_else(|| {
            OpsError::Operation(
                "update_animations needs animationIds: an array of 1 to 5000 animation IDs or { layerId, animationId } pairs."
                    .to_string(),
            )
        })?;
    if raw_ids.is_empty() || raw_ids.len() > 5000 {
        return Err(OpsError::Operation(
            "update_animations needs animationIds: an array of 1 to 5000 animation IDs or { layerId, animationId } pairs."
                .to_string(),
        ));
    }
    if op.contains_key("properties") && op.contains_key("patch") {
        return Err(OpsError::Operation(
            "update_animations takes properties or patch, not both.".to_string(),
        ));
    }
    let props = op
        .get("properties")
        .or_else(|| op.get("patch"))
        .and_then(Value::as_object)
        .filter(|m| !m.is_empty())
        .ok_or_else(|| {
            OpsError::Operation(
                "update_animations needs properties: an object with the animation properties to change, such as { \"start\": 1 }."
                    .to_string(),
            )
        })?;
    if props.contains_key("id") {
        return Err(OpsError::Operation(
            "update_animations can't change an animation's id.".to_string(),
        ));
    }
    if let Some(prob) = enabled_value_problem(props, "update_animations") {
        return Err(OpsError::Operation(prob));
    }

    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;

    let mut owners: HashMap<String, (String, Vec<String>)> = HashMap::new();
    for layer in &scene.layers {
        if let Ok(entries) = animation_tree_entries(&layer.animations, false, true) {
            for e in entries {
                owners.insert(e.animation.id().to_string(), (layer.id.clone(), e.parents));
            }
        }
    }

    let mut resolved: Vec<(String, String, Vec<String>)> = Vec::with_capacity(raw_ids.len());
    let mut seen = HashSet::new();
    for item in raw_ids {
        let (pair_layer, aid) = if let Some(obj) = item.as_object() {
            let lid = obj.get("layerId").and_then(Value::as_str).ok_or_else(|| {
                OpsError::Operation(
                    "update_animations animationIds entries must be animation IDs or { layerId, animationId } pairs of strings."
                        .to_string(),
                )
            })?;
            let id = obj.get("animationId").and_then(Value::as_str).ok_or_else(|| {
                OpsError::Operation(
                    "update_animations animationIds entries must be animation IDs or { layerId, animationId } pairs of strings."
                        .to_string(),
                )
            })?;
            (Some(lid), id)
        } else if let Some(id) = item.as_str() {
            (None, id)
        } else {
            return Err(OpsError::Operation(
                "update_animations animationIds entries must be animation IDs or { layerId, animationId } pairs of strings."
                    .to_string(),
            ));
        };

        let Some((found_layer, parents)) = owners.get(aid) else {
            let msg = match pair_layer {
                Some(lid) => format!("Animation {aid} was not found on layer {lid}."),
                None => format!("Animation {aid} was not found."),
            };
            return Err(OpsError::Operation(msg));
        };
        if let Some(lid) = pair_layer
            && found_layer != lid
        {
            return Err(OpsError::Operation(format!(
                "Animation {aid} was not found on layer {lid}."
            )));
        }
        if !seen.insert(aid.to_string()) {
            return Err(OpsError::Operation(
                "update_animations lists an animation more than once.".to_string(),
            ));
        }
        resolved.push((found_layer.clone(), aid.to_string(), parents.clone()));
    }

    if resolved
        .iter()
        .any(|(_, _, parents)| parents.iter().any(|p| seen.contains(p)))
    {
        return Err(OpsError::Operation(
            "update_animations cannot edit a Composed group and one of its members together."
                .to_string(),
        ));
    }

    let changes: Vec<AnimationEditChange> = resolved
        .into_iter()
        .map(|(layer_id, animation_id, _)| AnimationEditChange {
            layer_id,
            animation_id,
            patch: props.clone(),
        })
        .collect();
    let next = edit_scene_animations(document, scene_id, &changes, fonts)?.ok_or_else(|| {
        OpsError::Operation("update_animations did not find any selected animations.".to_string())
    })?;
    document.scenes = next.scenes;
    Ok(())
}

/// Execute `stagger_animations`.
pub fn stagger_scene_animations(
    document: &mut Document,
    scene_id: &str,
    op: &Map<String, Value>,
    fonts: Option<&FontRegistry>,
) -> Result<(), OpsError> {
    let order_str = op
        .get("order")
        .and_then(Value::as_str)
        .unwrap_or("timeline");
    let order = match order_str {
        "timeline" => StaggerOrder::Timeline,
        "reverse" => StaggerOrder::Reverse,
        "selection" => StaggerOrder::Selection,
        "center" | "center-out" => StaggerOrder::Center,
        "random" => StaggerOrder::Random,
        other => {
            return Err(OpsError::Operation(format!(
                "stagger_animations order \"{other}\" is not supported."
            )));
        }
    };
    if op.contains_key("seed") && order != StaggerOrder::Random {
        return Err(OpsError::Operation(
            "stagger_animations seed is only used with order \"random\".".to_string(),
        ));
    }
    let delay = op.get("delay").and_then(Value::as_f64).ok_or_else(|| {
        OpsError::Operation("stagger_animations needs a numeric delay.".to_string())
    })?;
    let seed = op.get("seed").and_then(Value::as_u64).unwrap_or(1) as u32;
    let raw_items = op
        .get("items")
        .and_then(Value::as_array)
        .filter(|a| !a.is_empty())
        .ok_or_else(|| {
            OpsError::Operation("stagger_animations needs a non-empty items array.".to_string())
        })?;

    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?
        .clone();

    // Index all animations on scene layers.
    let mut anim_index: HashMap<String, (String, Animation)> = HashMap::new();
    for layer in &scene.layers {
        if let Ok(entries) = animation_tree_entries(&layer.animations, false, true) {
            for e in entries {
                anim_index.insert(
                    e.animation.id().to_string(),
                    (layer.id.clone(), e.animation),
                );
            }
        }
    }

    let mut stagger_items: Vec<StaggerItem> = Vec::new();
    let mut all_anim_ids: Vec<String> = Vec::new();
    for item in raw_items {
        let mut parts: Vec<StaggerPart> = Vec::new();
        let mut item_ids: Vec<String> = Vec::new();
        if let Some(s) = item.as_str() {
            item_ids.push(s.to_string());
        } else if let Some(arr) = item.as_array() {
            for elem in arr {
                if let Some(s) = elem.as_str() {
                    item_ids.push(s.to_string());
                } else if let Some(obj) = elem.as_object()
                    && let Some(aid) = obj.get("animationId").and_then(Value::as_str)
                {
                    item_ids.push(aid.to_string());
                }
            }
        } else if let Some(obj) = item.as_object() {
            if let Some(aid) = obj.get("animationId").and_then(Value::as_str) {
                item_ids.push(aid.to_string());
            } else if let Some(aids) = obj.get("animationIds").and_then(Value::as_array) {
                for a in aids {
                    if let Some(s) = a.as_str() {
                        item_ids.push(s.to_string());
                    }
                }
            }
        }

        for aid in item_ids {
            let Some((lid, anim)) = anim_index.get(&aid) else {
                return Err(OpsError::Operation(format!(
                    "stagger_animations animation {aid} was not found in scene {scene_id}."
                )));
            };
            let layer = scene.layers.iter().find(|l| &l.id == lid).unwrap();
            let dur = animation_playback_length(layer, anim, fonts).unwrap_or(0.0);
            let raw_dur = match anim {
                Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => Some(t.duration),
                Animation::Counter(c) => Some(c.duration),
                Animation::Effect(e) => Some(e.duration),
                _ => None,
            };
            parts.push(StaggerPart {
                layer_id: lid.clone(),
                animation_id: aid.clone(),
                start: anim.start(),
                duration: raw_dur,
                length: dur,
            });
            all_anim_ids.push(aid);
        }
        if !parts.is_empty() {
            let pos = stagger_items.len();
            let key = parts
                .first()
                .map(|p| p.animation_id.clone())
                .unwrap_or_else(|| format!("item-{pos}"));
            stagger_items.push(StaggerItem {
                key: key.clone(),
                label: key,
                position: pos,
                parts,
            });
        }
    }

    assert_no_ancestor_animation_selection(&scene, &all_anim_ids, "stagger_animations")?;
    let plan = stagger_plan(&stagger_items, delay, order, seed, scene.duration);
    if let Some(prob) = plan.problem {
        return Err(OpsError::Operation(prob));
    }
    if plan.changes.is_empty() {
        return Ok(());
    }
    let edit_changes: Vec<AnimationEditChange> = plan
        .changes
        .into_iter()
        .map(|ch| {
            let mut patch = Map::new();
            patch.insert("start".to_string(), Value::from(ch.start));
            AnimationEditChange {
                layer_id: ch.layer_id,
                animation_id: ch.animation_id,
                patch,
            }
        })
        .collect();
    if let Some(next) = edit_scene_animations(document, scene_id, &edit_changes, fonts)? {
        document.scenes = next.scenes;
    }
    Ok(())
}

fn fill_left_out_from(anim: &mut Animation, layer: &Layer) {
    let (Animation::In(t) | Animation::Out(t) | Animation::Custom(t)) = anim else {
        return;
    };
    if t.from_current == Some(true) || t.preset.is_some() || layer.animations.is_empty() {
        return;
    }
    let missing: Vec<String> =
        t.to.keys()
            .filter(|k| !t.from.contains_key(*k))
            .cloned()
            .collect();
    if missing.is_empty() {
        return;
    }
    let mut probe = t.clone();
    probe.from_current = Some(true);
    probe.from = BTreeMap::new();
    probe.preset = None;
    let probe_anim = Animation::Custom(probe);

    let sample = |anims: &[Animation]| -> BTreeMap<String, Value> {
        let mut l = layer.clone();
        l.animations = anims.to_vec();
        l.animations.push(probe_anim.clone());
        let ctx = EvalContext::default();
        if let Ok(resolved) = resolve_initial_animations(&l, &ctx)
            && let Some(Animation::Custom(last)) = resolved.last()
        {
            return last.from.clone();
        }
        BTreeMap::new()
    };

    let drawn = sample(&layer.animations);
    let own = sample(&[]);
    for key in missing {
        if let Some(dv) = drawn.get(&key)
            && own.get(&key) != Some(dv)
        {
            t.from.insert(key, dv.clone());
        }
    }
}

fn with_animation_defaults(raw: &Value) -> Value {
    let Some(obj) = raw.as_object() else {
        return raw.clone();
    };
    let mut out = obj.clone();
    let kind = obj.get("kind").and_then(Value::as_str).unwrap_or("");
    if !out.contains_key("name") {
        let default_name = match kind {
            "in" => "In".to_string(),
            "out" => "Out".to_string(),
            "custom" => "Custom".to_string(),
            "counter" => "Counter".to_string(),
            "hide" => "Hide".to_string(),
            "show" => "Show".to_string(),
            "change-text" => "Change text".to_string(),
            "composed" => "Group".to_string(),
            "effect" => obj
                .get("effect")
                .and_then(Value::as_str)
                .and_then(|key| match key {
                    PROGRAM_EFFECT => Some("Program".to_string()),
                    key => effect_definition(key).ok().map(|d| d.label.to_string()),
                })
                .unwrap_or_else(|| "Effect".to_string()),
            _ => "Animation".to_string(),
        };
        out.insert("name".to_string(), Value::String(default_name));
    }
    if !out.contains_key("id") {
        out.insert("id".to_string(), Value::String(Uuid::new_v4().to_string()));
    }
    if !out.contains_key("easing") && matches!(kind, "in" | "out" | "custom" | "counter") {
        let only_fades = (kind == "in" || kind == "out") && {
            let from_keys = obj
                .get("from")
                .and_then(Value::as_object)
                .map(|m| m.keys().collect::<Vec<_>>())
                .unwrap_or_default();
            let to_keys = obj
                .get("to")
                .and_then(Value::as_object)
                .map(|m| m.keys().collect::<Vec<_>>())
                .unwrap_or_default();
            let total = from_keys.len() + to_keys.len();
            total > 0
                && from_keys
                    .iter()
                    .chain(to_keys.iter())
                    .all(|k| *k == "opacity")
        };
        out.insert(
            "easing".to_string(),
            Value::String(if only_fades { "quart-out" } else { "expo-out" }.to_string()),
        );
    }
    if let Some(arr) = obj.get("animations").and_then(Value::as_array) {
        out.insert(
            "animations".to_string(),
            Value::Array(arr.iter().map(with_animation_defaults).collect()),
        );
    }
    Value::Object(out)
}

/// Build a semantic `TimingContext` from a document and scene (beats, cues, fps, layer spans).
pub fn build_timing_context<'a>(document: &'a Document, scene: &'a Scene) -> TimingContext<'a> {
    build_timing_context_parts(
        document.fps.map(|f| f.as_f64()).unwrap_or(30.0),
        document.rhythm.as_ref().map(|r| (r.bpm, r.offset)),
        document.cues.as_deref().unwrap_or(&[]),
        scene,
    )
}

/// Build a semantic `TimingContext` from borrowed document fields and a single target scene,
/// avoiding cloning the full `Document` during batch operations.
pub fn build_timing_context_parts<'a>(
    fps: f64,
    rhythm: Option<(f64, f64)>,
    doc_cues: &'a [kino_schema::Cue],
    scene: &'a Scene,
) -> TimingContext<'a> {
    let (bpm, beat_offset) = match rhythm {
        Some((b, o)) => (Some(b), o),
        None => (None, 0.0),
    };
    let cues: Vec<TimingCue<'a>> = doc_cues
        .iter()
        .map(|c| TimingCue {
            name: c.name.as_str(),
            time: c.time,
        })
        .collect();
    let mut layer_spans: Vec<(&'a str, TimingSpan)> = Vec::new();
    let mut last_end = 0.0_f64;
    for l in &scene.layers {
        let mut s = f64::INFINITY;
        let mut e = f64::NEG_INFINITY;
        for a in &l.animations {
            let st = a.start();
            let len = animation_playback_length(l, a, None).unwrap_or(0.0);
            if st.is_finite() {
                s = s.min(st);
                let end = st + len.max(0.0);
                if end.is_finite() {
                    e = e.max(end);
                }
            }
        }
        if s.is_finite() && e.is_finite() {
            layer_spans.push((l.id.as_str(), TimingSpan { start: s, end: e }));
            last_end = last_end.max(e);
        }
    }
    TimingContext {
        scene_duration: scene.duration,
        fps,
        bpm,
        beat_offset,
        beats_per_bar: 4.0,
        cues,
        last_end,
        layer_spans,
    }
}

fn scene_only_timing_context(scene: &Scene) -> TimingContext<'_> {
    let mut layer_spans = Vec::new();
    let mut last_end = 0.0_f64;
    for l in &scene.layers {
        let mut s = f64::INFINITY;
        let mut e = f64::NEG_INFINITY;
        for a in &l.animations {
            let st = a.start();
            let len = animation_playback_length(l, a, None).unwrap_or(0.0);
            if st.is_finite() {
                s = s.min(st);
                let end = st + len.max(0.0);
                if end.is_finite() {
                    e = e.max(end);
                }
            }
        }
        if s.is_finite() && e.is_finite() {
            layer_spans.push((l.id.as_str(), TimingSpan { start: s, end: e }));
            last_end = last_end.max(e);
        }
    }
    TimingContext {
        scene_duration: scene.duration,
        fps: 30.0,
        bpm: None,
        beat_offset: 0.0,
        beats_per_bar: 4.0,
        cues: Vec::new(),
        last_end,
        layer_spans,
    }
}

fn resolve_start_value(raw: Option<&Value>, timing: &TimingContext<'_>) -> Result<f64, OpsError> {
    let Some(val) = raw else {
        return Ok(0.0);
    };
    if let Some(n) = val.as_f64() {
        return Ok(if n.is_finite() && n >= 0.0 { n } else { 0.0 });
    }
    resolve_at_value(val, timing).map_err(|e| OpsError::Operation(e.to_string()))
}

/// The second `layer` itself comes on screen, to the millisecond.
fn comes_on(layer: &Layer, scene_duration: f64) -> f64 {
    let (from, _) = shown_range(layer, scene_duration).unwrap_or((0.0, scene_duration));
    (from * 1000.0).round() / 1000.0
}

/// `"layer"` and `"layer+0.4"`: seconds counted from when `layer` itself comes on screen.
fn start_from_layer(raw: Option<&Value>, layer: &Layer, scene_duration: f64) -> Option<f64> {
    let offset = raw?.as_str()?.trim().strip_prefix("layer")?.trim();
    let offset = match offset {
        "" => 0.0,
        text if text.starts_with(['+', '-']) => {
            text.trim_end_matches('s').replace(' ', "").parse().ok()?
        }
        _ => return None,
    };
    let from = comes_on(layer, scene_duration);
    Some(((from + offset).max(0.0) * 1000.0).round() / 1000.0)
}

/// Gives every digit of a layer that counts the same width, so the number does not shake sideways
/// while it counts. Done when the counter is added, so films already saved keep their look, and
/// `tabularNumbers: false` stays as given.
pub(crate) fn steady_counter_digits(layer: &mut Layer) {
    if layer.tabular_numbers.is_none()
        && layer
            .animations
            .iter()
            .any(|a| matches!(a, Animation::Counter(_)))
    {
        layer.tabular_numbers = Some(true);
    }
}

/// Execute `add_animation` using scene-local timing.
pub fn add_layer_animation(
    scene: &Scene,
    layer: &mut Layer,
    op: &Map<String, Value>,
) -> Result<Option<Value>, OpsError> {
    let timing = scene_only_timing_context(scene);
    add_layer_animation_with_context(scene, layer, op, &timing)
}

/// Execute `add_animation` with document-level semantic timing resolution (`beat:`, `bar:`, `cue:`,
/// `after:<id>`, `with:<id>+offset`, `f12`, or plain seconds) and canvas-scaled preset distances.
/// Returns optional report value (e.g. `handDrawn` easing note).
pub fn add_layer_animation_with_context(
    scene: &Scene,
    layer: &mut Layer,
    op: &Map<String, Value>,
    timing: &TimingContext<'_>,
) -> Result<Option<Value>, OpsError> {
    let mut report: Option<Value> = None;
    let raw_anim_opt = op.get("animation");
    let anim_id = op
        .get("id")
        .and_then(Value::as_str)
        .map(String::from)
        .or_else(|| {
            raw_anim_opt
                .and_then(|v| v.get("id"))
                .and_then(Value::as_str)
                .map(String::from)
        })
        .unwrap_or_else(|| Uuid::new_v4().to_string());

    let start_of = |raw: Option<&Value>| match start_from_layer(raw, layer, scene.duration) {
        Some(start) => Ok(start),
        None => resolve_start_value(raw, timing),
    };
    let resolved_op_start = if op.contains_key("start") {
        Some(start_of(op.get("start"))?)
    } else {
        None
    };
    // Left out, it starts when the layer comes on: from second 0 a later layer's would be over,
    // or half done, before anyone sees it.
    let start = resolved_op_start.unwrap_or_else(|| comes_on(layer, scene.duration));

    let mut added: Animation = if let Some(raw_val) = raw_anim_opt {
        let mut defaulted = with_animation_defaults(raw_val);
        if let Some(data) = defaulted.get_mut("data") {
            *data = serde_json::json!(crate::data_lists::data_names(Some(data))?);
        }
        if let Some(obj) = defaulted.as_object_mut()
            && let Some(raw_start) = obj.get("start").cloned()
            && raw_start.is_string()
        {
            let st = start_of(Some(&raw_start))?;
            obj.insert("start".to_string(), Value::from(st));
        }
        if raw_val.get("start").is_none()
            && let Some(obj) = defaulted.as_object_mut()
        {
            obj.insert("start".to_string(), Value::from(start));
        }
        let mut parsed: Animation = serde_json::from_value(defaulted)
            .map_err(|e| OpsError::Operation(format!("Invalid animation: {e}")))?;
        if let Animation::Effect(effect) = &mut parsed
            && let Some(code) = &mut effect.code
        {
            *code = crate::data_lists::with_data_lines(code, &effect.data);
        }
        with_animation_id(&parsed, anim_id)
    } else if op.get("effect").and_then(Value::as_str) == Some(PROGRAM_EFFECT) {
        Animation::Effect(crate::programs::create(scene, layer, op, start, anim_id)?)
    } else if let Some(effect_key) = op.get("effect").and_then(Value::as_str) {
        let params: BTreeMap<String, Value> = op
            .get("parameters")
            .and_then(Value::as_object)
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        let dur_opt = op.get("duration").and_then(Value::as_f64);
        let mut eff =
            create_effect_animation(effect_key, layer, start, scene.duration, anim_id, &params)
                .map_err(|e| OpsError::Operation(e.to_string()))?;
        if let Some(d) = dur_opt {
            eff.duration = d;
        }
        eff.inputs = crate::programs::inputs(op, scene)?;
        Animation::Effect(eff)
    } else {
        let preset_id = op
            .get("preset")
            .and_then(Value::as_str)
            .unwrap_or("fade-in");
        let mode = op.get("mode").and_then(Value::as_str);
        let params: BTreeMap<String, Value> = op
            .get("parameters")
            .and_then(Value::as_object)
            .map(|m| m.iter().map(|(k, v)| (k.clone(), v.clone())).collect())
            .unwrap_or_default();
        let is_text = layer.layer_type == LayerType::Text;
        if mode.is_some() || !params.is_empty() {
            if let Some(resolved_preset) =
                resolve_preset(preset_id, mode, &params, is_text.then_some(true))
                    .map_err(|e| OpsError::Operation(e.to_string()))?
            {
                let mut base = preset_animation_for_frame(
                    preset_id,
                    layer,
                    start,
                    &anim_id,
                    scene.width,
                    scene.height,
                )
                .map_err(|e| OpsError::Operation(e.to_string()))?;
                if let Ok(generated) =
                    preset_values_for_frame(&resolved_preset, layer, scene.width, scene.height)
                {
                    if let Animation::In(ref mut t)
                    | Animation::Out(ref mut t)
                    | Animation::Custom(ref mut t) = base
                    {
                        t.from = generated.from;
                        t.to = generated.to;
                        // Named for the mode and direction asked for, not the preset's own.
                        if t.preset
                            .as_ref()
                            .is_some_and(|p| preset_animation_name(p) == t.name)
                        {
                            t.name = preset_animation_name(&resolved_preset);
                        }
                        t.preset = Some(resolved_preset.clone());
                        t.discrete = generated.discrete;
                    }
                    if generated.kind == "in" && !matches!(base, Animation::In(_)) {
                        if let Animation::Out(t) | Animation::Custom(t) = base {
                            base = Animation::In(t);
                        }
                    } else if generated.kind == "out"
                        && !matches!(base, Animation::Out(_))
                        && let Animation::In(t) | Animation::Custom(t) = base
                    {
                        base = Animation::Out(t);
                    }
                }
                base
            } else {
                preset_animation_for_frame(
                    preset_id,
                    layer,
                    start,
                    &anim_id,
                    scene.width,
                    scene.height,
                )
                .map_err(|e| OpsError::Operation(e.to_string()))?
            }
        } else {
            preset_animation_for_frame(preset_id, layer, start, &anim_id, scene.width, scene.height)
                .map_err(|e| OpsError::Operation(e.to_string()))?
        }
    };

    // Apply top-level overrides (easing, intensity, name, unit fields, optional fields, hold, anchor, from).
    let mut anim_val =
        serde_json::to_value(&added).map_err(|e| OpsError::Operation(e.to_string()))?;
    if let Some(obj) = anim_val.as_object_mut() {
        if let Some(easing) = op.get("easing") {
            obj.insert("easing".to_string(), easing.clone());
        } else if layer.extra.contains_key("doodleFrom")
            && raw_anim_opt.and_then(|v| v.get("easing")).is_none()
            && draws_stroke(&added)
        {
            obj.insert(
                "easing".to_string(),
                EasingSpec::CubicBezier(HAND_DRAWN_EASING).to_value(),
            );
            report = Some(serde_json::json!({
                "handDrawn": {
                    "layerId": layer.id,
                    "easing": HAND_DRAWN_EASING,
                }
            }));
        }
        if let Some(intensity) = op.get("intensity") {
            obj.insert("intensity".to_string(), intensity.clone());
        }
        if raw_anim_opt.is_none()
            && let Some(name) = op
                .get("name")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
        {
            obj.insert("name".to_string(), Value::String(name.to_string()));
        }
        let unit_present: Vec<&str> = UNIT_FIELDS
            .iter()
            .copied()
            .filter(|f| op.contains_key(*f))
            .collect();
        if !unit_present.is_empty() && layer.layer_type != LayerType::Text {
            let verb = if unit_present.len() == 1 {
                "spaces"
            } else {
                "space"
            };
            let pron = if unit_present.len() == 1 {
                "it"
            } else {
                "them"
            };
            let lname = if layer.name.is_empty() {
                &layer.id
            } else {
                &layer.name
            };
            return Err(OpsError::Operation(format!(
                "add_animation {} {verb} a text layer's letters, words or lines; {lname} is a {} layer, so leave {pron} out.",
                unit_present.join(", "),
                layer.layer_type.as_str()
            )));
        }
        for f in unit_present {
            obj.insert(f.to_string(), op[f].clone());
        }
        for &f in OPTIONAL_ANIMATION_FIELDS {
            if let Some(v) = op.get(f) {
                obj.insert(f.to_string(), v.clone());
            }
        }
        if let Some(hold_val) = op.get("hold") {
            if !matches!(added, Animation::Effect(_)) {
                return Err(OpsError::Operation(
                    "add_animation hold is for an effect (hold:true keeps its end value, false goes back to rest); leave it out here."
                        .to_string(),
                ));
            }
            obj.insert("hold".to_string(), hold_val.clone());
        }
        if let Some(from_val) = op.get("from")
            && matches!(added, Animation::Effect(_))
        {
            obj.insert("from".to_string(), from_val.clone());
        }
    }
    added = serde_json::from_value(anim_val)
        .map_err(|e| OpsError::Operation(format!("Invalid animation fields: {e}")))?;

    // Anchor handling: Resize keeps its own anchor; rotate/scale/skew sets layer.anchor pivot.
    if let Some(anchor_val) = op.get("anchor") {
        let keys: Vec<String> = match &added {
            Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                t.from.keys().chain(t.to.keys()).cloned().collect()
            }
            _ => Vec::new(),
        };
        let has_size = keys.iter().any(|k| k == "width" || k == "height");
        if has_size {
            if anchor_val.is_null() {
                if let Animation::In(ref mut t)
                | Animation::Out(ref mut t)
                | Animation::Custom(ref mut t) = added
                {
                    t.anchor = None;
                }
            } else {
                let parsed_anchor = anchor_val
                    .as_str()
                    .and_then(parse_resize_anchor)
                    .ok_or_else(|| {
                        OpsError::Operation(
                            "add_animation anchor on a Resize is the point of the box that stays put: one of center, top-left, top, top-right, right, bottom-right, bottom, bottom-left, left."
                                .to_string(),
                        )
                    })?;
                if let Animation::In(ref mut t)
                | Animation::Out(ref mut t)
                | Animation::Custom(ref mut t) = added
                {
                    t.anchor = Some(parsed_anchor);
                }
            }
        } else {
            if !keys.iter().any(|k| PIVOT_KEYS.contains(&k.as_str())) {
                let unique: Vec<&str> = keys.iter().map(String::as_str).collect();
                return Err(OpsError::Operation(format!(
                    "add_animation anchor is the point a rotate or scale turns about; this animation changes {}. Leave anchor out, or set the layer's anchor with update_layer.",
                    if unique.is_empty() {
                        "no transform".to_string()
                    } else {
                        unique.join(", ")
                    }
                )));
            }
            if anchor_val.is_null() {
                layer.anchor = None;
            } else if let Some(s) = anchor_val.as_str() {
                let (u, v) = resize_anchor_uv(s).ok_or_else(|| {
                    OpsError::Operation(format!(
                        "add_animation anchor must be [x, y] in percent of {}'s box (0 0 top-left, 100 100 bottom-right) or a name like \"top-left\".",
                        layer.name
                    ))
                })?;
                layer.anchor = Some([u * 100.0, v * 100.0]);
            } else if let Some(arr) = anchor_val.as_array() {
                if arr.len() != 2 {
                    return Err(OpsError::Operation(format!(
                        "add_animation anchor must be [x, y] in percent of {}'s box (0 0 top-left, 100 100 bottom-right) or a name like \"top-left\".",
                        layer.name
                    )));
                }
                let x = arr[0]
                    .as_f64()
                    .filter(|n| n.is_finite() && n.abs() <= 1000.0);
                let y = arr[1]
                    .as_f64()
                    .filter(|n| n.is_finite() && n.abs() <= 1000.0);
                match (x, y) {
                    (Some(ax), Some(ay)) => layer.anchor = Some([ax, ay]),
                    _ => {
                        return Err(OpsError::Operation(format!(
                            "add_animation anchor must be [x, y] in percent of {}'s box (0 0 top-left, 100 100 bottom-right) or a name like \"top-left\".",
                            layer.name
                        )));
                    }
                }
            } else {
                return Err(OpsError::Operation(format!(
                    "add_animation anchor must be [x, y] in percent of {}'s box (0 0 top-left, 100 100 bottom-right) or a name like \"top-left\".",
                    layer.name
                )));
            }
        }
    }

    // Ranged effect windowing.
    if let Animation::Effect(ref mut eff) = added {
        let is_ranged = definition_of(eff).is_ok_and(|d| d.kind == EffectKind::Ranged);
        if is_ranged {
            let full = raw_anim_opt;
            if full.is_none()
                && let Some(st) = resolved_op_start
            {
                eff.start = st.min((scene.duration - 0.001).max(0.0));
                if !op.contains_key("duration") {
                    eff.duration = (scene.duration - eff.start).max(0.001);
                }
            }
            let windowed =
                full.is_some() || op.contains_key("start") || op.contains_key("duration");
            let keep_still_chosen =
                op.contains_key("keepStill") || full.and_then(|v| v.get("keepStill")).is_some();
            if windowed && !keep_still_chosen {
                eff.keep_still = Some(KeepStill::Off);
            }
        }
    }

    if raw_anim_opt.is_some() {
        fill_left_out_from(&mut added, layer);
    }

    let mut probe_layer = layer.clone();
    probe_layer.animations.push(added.clone());
    if let Some(prob) = animation_list_problem(&probe_layer, &layer.animations, scene.duration) {
        return Err(OpsError::Operation(prob));
    }

    let shown = if raw_anim_opt.is_some() {
        None
    } else {
        show_before_entrance(layer, &added)
    };
    layer.animations.push(added);
    if let Some(s) = shown {
        layer.animations.push(s);
    }
    steady_counter_digits(layer);

    Ok(report)
}

/// Execute `update_animation`.
pub fn update_layer_animation(
    document: &mut Document,
    scene_id: &str,
    layer_id: &str,
    animation_id: &str,
    op: &Map<String, Value>,
    fonts: Option<&FontRegistry>,
) -> Result<(), OpsError> {
    let props = op
        .get("properties")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            OpsError::Operation(
                "update_animation needs properties: an object of the fields to change, such as { \"start\": 1 }."
                    .to_string(),
            )
        })?;
    if let Some(prob) = enabled_value_problem(props, "update_animation") {
        return Err(OpsError::Operation(prob));
    }
    let changes = vec![AnimationEditChange {
        layer_id: layer_id.to_string(),
        animation_id: animation_id.to_string(),
        patch: props.clone(),
    }];
    let next = edit_scene_animations(document, scene_id, &changes, fonts)?.ok_or_else(|| {
        OpsError::Operation(format!(
            "Animation {animation_id} was not found on layer {layer_id}."
        ))
    })?;
    document.scenes = next.scenes;
    Ok(())
}

/// Execute `delete_animation`.
pub fn delete_layer_animation(
    scene_moves: Option<&[SceneMove]>,
    layer: &mut Layer,
    animation: &Animation,
    pair: bool,
) -> Result<(), OpsError> {
    let partners = if pair {
        animation_partners(layer, animation, scene_moves)
    } else {
        Vec::new()
    };
    let after_main = edit_animation_tree(&layer.animations, animation.id(), |_| Ok(None))?;
    let mut next = follow_entrance(&after_main, animation, None);
    for p in partners {
        next = edit_animation_tree(&next, p.id(), |_| Ok(None))?;
    }
    layer.animations = next;
    Ok(())
}
