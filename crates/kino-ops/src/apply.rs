//! Main transactional editing dispatcher for all `ENGINE_OPERATION_TYPES`.

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_anim::{
    StaggerItem, StaggerOrder, StaggerPart, animation_playback_length, animation_tree_entries,
    box_style_patch, create_component_instance, stagger_plan,
};
use kino_audio_plan::common::{BED_SECONDS, TAIL_FADE, make_volume_anim};
use kino_geom::{
    BoundingBox, best_contrast_fill, cover_box, frame_scale, parse_css_color,
    place_without_overlap, safe_area, seeded_style_for_project,
};
use kino_schema::{
    Animation, AudioFxRack, CameraSpec, DepthCutSpec, Document, FillRule, FrameRate, Layer,
    LayerMaterialSpec, LayerType, MAX_VOLUME, MaskMode, Paint, ProceduralBackdropSpec, Scene,
    StemMixSpec, TextPathSpec, create_layer, create_scene, is_valid_id, parse_document_value,
};
use kino_text::{FontRegistry, merge_axes, normalize_axes};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::OpsError;
use crate::animations::{
    add_layer_animation_with_context, animation_list_problem, apply_animation_group_op,
    background_animation_problem, build_timing_context_parts, delete_layer_animation,
    is_animation_group_op, rename_scene_animation, scene_animation_problem,
    stagger_scene_animations, update_layer_animation, update_scene_animations,
};
use crate::audio_ops::{apply_audio_caption_operation, is_audio_caption_op, song_piece_operations};
use crate::bulk::{BulkMediaRecord, apply_bulk_create, parse_csv, plan_bulk_create};
use crate::components::{
    UploadedMediaRecord, assert_replacement_keeps_overrides, component_overrides_with_patch,
    component_overrides_without, create_component_from_layers, detach_component,
    duplicate_scene_in_document, layer_with_replacement_media, media_id_from_source,
    next_scene_position,
};
use crate::grouping::{
    MoveTarget, ORDER_MOVES, ReorderTarget, group_layers, is_effectively_locked, move_layers,
    reorder_layers, set_layer_flags, ungroup_layers,
};
use crate::helpers::{
    SoundLevelData, apply_json_patch_to_layer, apply_poses, apply_project_update,
    apply_style_text_range, board_span_before, color_filter_steps, convert_layer_to_shape,
    extract_focus_anchor, fit_new_text, follow_board_length, follow_clip_timing,
    follow_last_layers, follow_scene_length, frame_shot, kept_waivers, no_layer_named,
    normalize_letterbox_value, normalize_scene_finish_value, normalize_shutter_angle,
    outline_text_layers, patch_text_layer, refresh_behavior_links, script_patch,
    settle_deleted_moves, with_doodle, with_waiver, without_waiver,
};
use crate::masking::{create_mask, remove_masks, validate_mask_fields};
use crate::stand::settle_stand;
use crate::transform::{
    ALIGNMENT_IDS, align_layers, alignment_frame, edit_layers, move_preset_animations,
};

/// All supported `ENGINE_OPERATION_TYPES`.
pub const ENGINE_OPERATION_TYPES: &[&str] = &[
    // Document ops (9)
    "rename_project",
    "update_project",
    "waive_check",
    "unwaive_check",
    "set_data",
    "set_code",
    "color_filter",
    "add_scene",
    "create_component_from_layers",
    // Audio/caption/sequence ops (12)
    "set_cues",
    "add_captions",
    "detect_beats",
    "add_sequence",
    "cut_speech",
    "sync_clips",
    "duck_audio",
    "fit_music",
    "place_broll",
    "keep_line",
    "place_sounds",
    "song_move",
    // Scene ops (20)
    "duplicate_scene",
    "bulk_create",
    "update_scene",
    "create_component",
    "insert_component",
    "detach_component",
    "delete_scene",
    "add_layer",
    "align_layers",
    "group_layers",
    "create_mask",
    "remove_mask",
    "ungroup_layer",
    "reorder_layer",
    "set_layer_flags",
    "move_layers",
    "update_layers",
    "update_animations",
    "rename_animation",
    "stagger_animations",
    // Animation group ops (4)
    "group_animations",
    "ungroup_animations",
    "duplicate_animations",
    "convert_to_actions",
    // Layer ops (10)
    "frame_shot",
    "style_text_range",
    "replace_media",
    "convert_to_shape",
    "outline_text",
    "set_component_overrides",
    "reset_component_overrides",
    "update_layer",
    "delete_layer",
    "add_animation",
    // Animation ops (2)
    "update_animation",
    "delete_animation",
];

/// Context passed to `apply_operations` (`fonts`, uploaded media maps, measured sound levels).
#[derive(Default)]
pub struct OperationContext<'a> {
    pub fonts: Option<&'a FontRegistry>,
    pub media_by_src: HashMap<String, BulkMediaRecord>,
    pub media_by_id: HashMap<String, UploadedMediaRecord>,
    pub sound_levels: HashMap<String, SoundLevelData>,
    /// These are the first operations of a longer edit, and a later one may replace or delete a
    /// program that no longer works: the caller runs `check_programs` when all are in.
    pub programs_later: bool,
}

/// Side-channel receipt report emitted by one operation or post-pass (`reports` Map in JS).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OperationReport {
    pub operation_index: Option<usize>,
    pub operation_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene_id: Option<String>,
    pub report: Value,
}

/// Output of `apply_operations`.
#[derive(Debug, Clone, PartialEq)]
pub struct ApplyResult {
    pub document: Document,
    pub reports: Vec<OperationReport>,
}

fn parse_layer_id_list(val: Option<&Value>, op_name: &str) -> Result<Vec<String>, OpsError> {
    let arr = val.and_then(Value::as_array).ok_or_else(|| {
        OpsError::Operation(format!(
            "{op_name} needs layerIds: an array of 1 to 5000 layer IDs."
        ))
    })?;
    if arr.is_empty() || arr.len() > 5000 {
        return Err(OpsError::Operation(format!(
            "{op_name} needs layerIds: an array of 1 to 5000 layer IDs."
        )));
    }
    let mut ids = Vec::with_capacity(arr.len());
    for item in arr {
        let s = item.as_str().ok_or_else(|| {
            OpsError::Operation(format!(
                "{op_name} needs layerIds: an array of 1 to 5000 layer IDs."
            ))
        })?;
        ids.push(s.to_string());
    }
    Ok(ids)
}

fn validate_path_fill_rule(
    layers: &[&Layer],
    properties: Option<&Map<String, Value>>,
    op_name: &str,
) -> Result<(), OpsError> {
    let Some(props) = properties else {
        return Ok(());
    };
    let Some(fr) = props.get("fillRule") else {
        return Ok(());
    };
    if layers.is_empty() || layers.iter().any(|l| l.layer_type != LayerType::Path) {
        return Err(OpsError::Operation(format!(
            "{op_name} fillRule can only be set on path layers."
        )));
    }
    if !matches!(fr.as_str(), Some("nonzero") | Some("evenodd")) {
        return Err(OpsError::Operation(format!(
            "{op_name} fillRule must be \"nonzero\" or \"evenodd\"."
        )));
    }
    Ok(())
}

fn check_finite_range(
    value: f64,
    min: f64,
    max: f64,
    op_name: &str,
    field: &str,
) -> Result<(), OpsError> {
    if !value.is_finite() || value < min || value > max {
        return Err(OpsError::Operation(format!(
            "{op_name} {field} must be a number between {min} and {max}."
        )));
    }
    Ok(())
}

fn validate_audio_cut_and_fx(
    layers: &[&Layer],
    properties: Option<&Map<String, Value>>,
    op_name: &str,
) -> Result<(), OpsError> {
    let Some(props) = properties else {
        return Ok(());
    };
    let has_lead = props.contains_key("audioLead");
    let has_trail = props.contains_key("audioTrail");
    let has_fx = props.contains_key("audioFx");
    if !has_lead && !has_trail && !has_fx {
        return Ok(());
    }
    if layers.is_empty()
        || layers
            .iter()
            .any(|l| !matches!(l.layer_type, LayerType::Audio | LayerType::Video))
    {
        return Err(OpsError::Operation(format!(
            "{op_name} audioLead, audioTrail, and audioFx can only be set on audio or video layers."
        )));
    }
    for key in ["audioLead", "audioTrail"] {
        if let Some(val) = props.get(key)
            && !val.is_null()
        {
            let num = val.as_f64().ok_or_else(|| {
                OpsError::Operation(format!("{op_name} {key} must be a number or null."))
            })?;
            check_finite_range(num, 0.0, 30.0, op_name, key)?;
        }
    }
    if let Some(fx_val) = props.get("audioFx")
        && !fx_val.is_null()
    {
        let rack: AudioFxRack = serde_json::from_value(fx_val.clone()).map_err(|e| {
            OpsError::Operation(format!("{op_name} audioFx has an invalid shape: {e}"))
        })?;
        if let Some(eq) = rack.eq {
            for (name, band) in [
                ("audioFx.eq.lowShelf", eq.low_shelf),
                ("audioFx.eq.lowMid", eq.low_mid),
                ("audioFx.eq.highMid", eq.high_mid),
                ("audioFx.eq.highShelf", eq.high_shelf),
            ] {
                check_finite_range(
                    band.freq_hz,
                    20.0,
                    20_000.0,
                    op_name,
                    &format!("{name}.freqHz"),
                )?;
                check_finite_range(
                    band.gain_db,
                    -24.0,
                    24.0,
                    op_name,
                    &format!("{name}.gainDb"),
                )?;
                check_finite_range(band.q, 0.1, 18.0, op_name, &format!("{name}.q"))?;
            }
        }
        if let Some(rev) = rack.reverb {
            check_finite_range(rev.mix, 0.0, 1.0, op_name, "audioFx.reverb.mix")?;
            check_finite_range(rev.decay_s, 0.1, 10.0, op_name, "audioFx.reverb.decayS")?;
            check_finite_range(rev.damping, 0.0, 1.0, op_name, "audioFx.reverb.damping")?;
            check_finite_range(
                rev.pre_delay_ms,
                0.0,
                200.0,
                op_name,
                "audioFx.reverb.preDelayMs",
            )?;
            check_finite_range(rev.room_size, 0.2, 2.5, op_name, "audioFx.reverb.roomSize")?;
            if let Some(tail) = rev.tail_s {
                check_finite_range(tail, 0.0, 12.0, op_name, "audioFx.reverb.tailS")?;
            }
        }
        if let Some(del) = rack.delay {
            check_finite_range(del.mix, 0.0, 1.0, op_name, "audioFx.delay.mix")?;
            check_finite_range(del.feedback, 0.0, 0.95, op_name, "audioFx.delay.feedback")?;
            if let Some(ms) = del.time_ms {
                check_finite_range(ms, 5.0, 2500.0, op_name, "audioFx.delay.timeMs")?;
            }
            if let Some(beats) = del.beats {
                check_finite_range(beats, 0.0625, 8.0, op_name, "audioFx.delay.beats")?;
            }
            if let Some(bpm) = del.bpm {
                check_finite_range(bpm, 30.0, 300.0, op_name, "audioFx.delay.bpm")?;
            }
            if let Some(tone) = del.tone_hz {
                check_finite_range(tone, 200.0, 20_000.0, op_name, "audioFx.delay.toneHz")?;
            }
            if let Some(tail) = del.tail_s {
                check_finite_range(tail, 0.0, 10.0, op_name, "audioFx.delay.tailS")?;
            }
        }
        if let Some(sat) = rack.saturation {
            check_finite_range(sat.drive, 0.0, 1.0, op_name, "audioFx.saturation.drive")?;
            check_finite_range(sat.mix, 0.0, 1.0, op_name, "audioFx.saturation.mix")?;
            if let Some(tone) = sat.tone_hz {
                check_finite_range(tone, 500.0, 20_000.0, op_name, "audioFx.saturation.toneHz")?;
            }
        }
        if let Some(tr) = rack.transient {
            check_finite_range(tr.attack, -1.0, 1.0, op_name, "audioFx.transient.attack")?;
            check_finite_range(tr.sustain, -1.0, 1.0, op_name, "audioFx.transient.sustain")?;
        }
        if let Some(width) = rack.stereo_width {
            check_finite_range(width, 0.0, 2.0, op_name, "audioFx.stereoWidth")?;
        }
        if let Some(sc) = rack.sidechain {
            check_finite_range(
                sc.threshold_db,
                -60.0,
                0.0,
                op_name,
                "audioFx.sidechain.thresholdDb",
            )?;
            check_finite_range(sc.ratio, 1.0, 20.0, op_name, "audioFx.sidechain.ratio")?;
            check_finite_range(
                sc.attack_ms,
                0.5,
                200.0,
                op_name,
                "audioFx.sidechain.attackMs",
            )?;
            check_finite_range(
                sc.release_ms,
                10.0,
                2000.0,
                op_name,
                "audioFx.sidechain.releaseMs",
            )?;
            check_finite_range(
                sc.max_reduction_db,
                0.0,
                24.0,
                op_name,
                "audioFx.sidechain.maxReductionDb",
            )?;
            check_finite_range(
                sc.mid_low_hz,
                100.0,
                8000.0,
                op_name,
                "audioFx.sidechain.midLowHz",
            )?;
            check_finite_range(
                sc.mid_high_hz,
                sc.mid_low_hz + 50.0,
                16_000.0,
                op_name,
                "audioFx.sidechain.midHighHz",
            )?;
            check_finite_range(
                sc.fullband_mix,
                0.0,
                1.0,
                op_name,
                "audioFx.sidechain.fullbandMix",
            )?;
        }
    }
    Ok(())
}

fn normalize_phase5_layer_patch(
    before: Option<&Layer>,
    props: &mut Map<String, Value>,
    op_name: &str,
) -> Result<(), OpsError> {
    // Shallow-merge partial `camera` patches onto the layer's existing `CameraSpec` so
    // `update_layer` can adjust one field (e.g. `panDeg`) without resetting `fovDeg`/`dofStrength`.
    if let Some(existing_cam) = before.and_then(|l| l.camera)
        && let Some(Value::Object(cam_patch)) = props.get("camera")
    {
        let mut merged = serde_json::to_value(existing_cam)
            .map_err(|e| OpsError::Operation(format!("{op_name} camera: {e}")))?;
        if let Some(obj) = merged.as_object_mut() {
            for (k, v) in cam_patch {
                if v.is_null() {
                    obj.remove(k);
                } else {
                    obj.insert(k.clone(), v.clone());
                }
            }
        }
        props.insert("camera".to_string(), merged);
    }

    // Normalize shorthand string material specs (e.g. "chrome") into canonical LayerMaterialSpec JSON.
    if let Some(mat_val) = props.get("material")
        && mat_val.is_string()
    {
        let spec = LayerMaterialSpec::from_value(mat_val)
            .map_err(|e| OpsError::Operation(format!("{op_name} {e}.")))?;
        props.insert("material".to_string(), spec.to_value());
    }
    Ok(())
}

fn validate_phase5_layer_fields(
    layers: &[&Layer],
    properties: Option<&Map<String, Value>>,
    op_name: &str,
) -> Result<(), OpsError> {
    let Some(props) = properties else {
        return Ok(());
    };

    if let Some(cam_val) = props.get("camera")
        && !cam_val.is_null()
    {
        if layers.is_empty() || layers.iter().any(|l| l.layer_type != LayerType::Camera) {
            return Err(OpsError::Operation(format!(
                "{op_name} camera can only be set on camera layers."
            )));
        }
        let spec: CameraSpec = serde_json::from_value(cam_val.clone()).map_err(|e| {
            OpsError::Operation(format!("{op_name} camera has an invalid shape: {e}"))
        })?;
        spec.validate()
            .map_err(|e| OpsError::Operation(format!("{op_name} {e}.")))?;
    }

    if let Some(z_val) = props.get("z")
        && !z_val.is_null()
    {
        if layers.is_empty() || layers.iter().any(|l| l.layer_type == LayerType::Audio) {
            return Err(OpsError::Operation(format!(
                "{op_name} z cannot be set on audio layers."
            )));
        }
        let z = z_val
            .as_f64()
            .ok_or_else(|| OpsError::Operation(format!("{op_name} z must be a number or null.")))?;
        check_finite_range(z, -100_000.0, 100_000.0, op_name, "z")?;
    }

    if let Some(mat_val) = props.get("material")
        && !mat_val.is_null()
    {
        if layers.is_empty()
            || layers
                .iter()
                .any(|l| matches!(l.layer_type, LayerType::Audio | LayerType::Camera))
        {
            return Err(OpsError::Operation(format!(
                "{op_name} material can only be set on drawn layers."
            )));
        }
        LayerMaterialSpec::from_value(mat_val)
            .map_err(|e| OpsError::Operation(format!("{op_name} {e}.")))?;
    }

    if let Some(proc_val) = props.get("procedural")
        && !proc_val.is_null()
    {
        if layers.is_empty()
            || layers
                .iter()
                .any(|l| matches!(l.layer_type, LayerType::Audio | LayerType::Camera))
        {
            return Err(OpsError::Operation(format!(
                "{op_name} procedural can only be set on drawn layers."
            )));
        }
        let spec: ProceduralBackdropSpec =
            serde_json::from_value(proc_val.clone()).map_err(|e| {
                OpsError::Operation(format!("{op_name} procedural has an invalid shape: {e}"))
            })?;
        spec.validate()
            .map_err(|e| OpsError::Operation(format!("{op_name} {e}.")))?;
    }

    if let Some(tp_val) = props.get("textPath")
        && !tp_val.is_null()
    {
        if layers.is_empty() || layers.iter().any(|l| l.layer_type != LayerType::Text) {
            return Err(OpsError::Operation(format!(
                "{op_name} textPath can only be set on text layers."
            )));
        }
        let spec: TextPathSpec = serde_json::from_value(tp_val.clone()).map_err(|e| {
            OpsError::Operation(format!("{op_name} textPath has an invalid shape: {e}"))
        })?;
        spec.validate()
            .map_err(|e| OpsError::Operation(format!("{op_name} {e}.")))?;
    }

    if let Some(dc_val) = props.get("depthCut")
        && !dc_val.is_null()
    {
        if layers.is_empty()
            || layers
                .iter()
                .any(|l| matches!(l.layer_type, LayerType::Audio | LayerType::Camera))
        {
            return Err(OpsError::Operation(format!(
                "{op_name} depthCut can only be set on drawn layers."
            )));
        }
        let spec: DepthCutSpec = serde_json::from_value(dc_val.clone()).map_err(|e| {
            OpsError::Operation(format!("{op_name} depthCut has an invalid shape: {e}"))
        })?;
        spec.validate()
            .map_err(|e| OpsError::Operation(format!("{op_name} {e}.")))?;
    }

    if let Some(sm_val) = props.get("stemMix")
        && !sm_val.is_null()
    {
        if layers.is_empty()
            || layers
                .iter()
                .any(|l| !matches!(l.layer_type, LayerType::Audio | LayerType::Video))
        {
            return Err(OpsError::Operation(format!(
                "{op_name} stemMix can only be set on audio or video layers."
            )));
        }
        let spec: StemMixSpec = serde_json::from_value(sm_val.clone()).map_err(|e| {
            OpsError::Operation(format!("{op_name} stemMix has an invalid shape: {e}"))
        })?;
        spec.validate()
            .map_err(|e| OpsError::Operation(format!("{op_name} {e}.")))?;
    }

    Ok(())
}

fn carry_volume(before: &Layer, layer: &mut Layer) -> Vec<Value> {
    if !matches!(layer.layer_type, LayerType::Audio | LayerType::Video) {
        return Vec::new();
    }
    let was = before.volume;
    let now = layer.volume;
    if !was.is_finite() || was <= 0.0 || !now.is_finite() || now < 0.0 || (was - now).abs() < 1e-6 {
        return Vec::new();
    }
    let has_match = layer.animations.iter().any(|a| match a {
        Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
            t.from
                .get("volume")
                .and_then(Value::as_f64)
                .is_some_and(|v| (v - was).abs() < 1e-3)
                || t.to
                    .get("volume")
                    .and_then(Value::as_f64)
                    .is_some_and(|v| (v - was).abs() < 1e-3)
        }
        _ => false,
    });
    if !has_match {
        return Vec::new();
    }
    let scale = now / was;
    let mut changed = Vec::new();
    for anim in &mut layer.animations {
        if let Animation::In(t) | Animation::Out(t) | Animation::Custom(t) = anim {
            let mut touched = false;
            if let Some(v) = t.from.get("volume").and_then(Value::as_f64) {
                let scaled = ((v * scale).min(MAX_VOLUME) * 1000.0).round() / 1000.0;
                t.from.insert("volume".to_string(), Value::from(scaled));
                touched = true;
            }
            if let Some(v) = t.to.get("volume").and_then(Value::as_f64) {
                let scaled = ((v * scale).min(MAX_VOLUME) * 1000.0).round() / 1000.0;
                t.to.insert("volume".to_string(), Value::from(scaled));
                touched = true;
            }
            if touched {
                changed.push(serde_json::json!({
                    "layerId": layer.id,
                    "animationId": t.id,
                    "name": t.name,
                    "what": "volume",
                }));
            }
        }
    }
    changed
}

/// Where the fade at the end of a bed starts and how long it is; none on a short sound.
fn tail_fade_place(layer: &Layer, scene_duration: f64) -> Option<(f64, f64)> {
    let start = layer.media_start.max(0.0);
    let span = if layer.media_duration > 0.0 {
        layer.media_duration
    } else if layer.media_source_duration > 0.0 {
        (layer.media_source_duration - layer.media_offset.max(0.0)).max(0.0)
    } else {
        (scene_duration - start).max(0.0)
    };
    let end = (start + span + layer.audio_trail_s.max(0.0)).min(scene_duration);
    let fade = ((end - start) * 0.1).clamp(0.15, 0.25);
    (end - start >= BED_SECONDS).then_some((end - fade, fade))
}

/// Moves a bed's own end fade from where it `was` to the bed's end now, after its place, length,
/// file or scene changed, so what is longer now is not silent. A fade somebody moved stays.
fn carry_tail_fade(was: Option<(f64, f64)>, layer: &mut Layer, scene_duration: f64) {
    if layer.layer_type != LayerType::Audio {
        return;
    }
    let now = tail_fade_place(layer, scene_duration);
    if was == now {
        return;
    }
    layer.animations.retain_mut(|anim| {
        let Animation::Custom(tail) = anim else {
            return true;
        };
        let its_own = tail.name == TAIL_FADE
            && was.is_some_and(|(start, _)| (tail.start - start).abs() < 0.01);
        if let (true, Some((start, fade))) = (its_own, now) {
            (tail.start, tail.duration) = (start, fade);
        }
        !its_own || now.is_some()
    });
}

fn carry_presets(
    before: &Layer,
    layer: &mut Layer,
    document: Option<&Document>,
    fonts: Option<&FontRegistry>,
) -> Vec<Value> {
    let (anims, moved) = move_preset_animations(before, layer, document, fonts);
    if !moved.is_empty() {
        layer.animations = anims;
    }
    moved
        .into_iter()
        .map(|(aid, name)| {
            serde_json::json!({
                "layerId": layer.id,
                "animationId": aid,
                "name": name,
            })
        })
        .collect()
}

/// Tracked entrance animation added within a single `apply_operations` batch for auto-staggering.
#[derive(Debug, Clone)]
struct BatchEntrance {
    scene_id: String,
    layer_id: String,
    anim_id: String,
    start_ms: i64,
    priority: u8,
    position: usize,
    length: f64,
}

fn semantic_stagger_priority(layer: &Layer) -> u8 {
    if let Some(role) = layer.role {
        return match role {
            kino_schema::LayerRole::Headline | kino_schema::LayerRole::Hero => 0,
            kino_schema::LayerRole::Subhead => 1,
            kino_schema::LayerRole::Body => 2,
            kino_schema::LayerRole::Cta | kino_schema::LayerRole::Logo => 3,
            kino_schema::LayerRole::Caption | kino_schema::LayerRole::Label => 4,
            kino_schema::LayerRole::Decor
            | kino_schema::LayerRole::Background
            | kino_schema::LayerRole::Ui
            | kino_schema::LayerRole::Music
            | kino_schema::LayerRole::Sfx => 5,
        };
    }
    if let Some(role) = layer.extra.get("role").and_then(Value::as_str) {
        return match role.to_ascii_lowercase().as_str() {
            "display" | "hero" | "title" | "headline" => 0,
            "subhead" | "subtitle" => 1,
            "body" | "callout" => 2,
            "accent" | "button" | "badge" | "cta" | "logo" => 3,
            "caption" | "label" | "eyebrow" => 4,
            _ => 5,
        };
    }
    match layer.layer_type {
        LayerType::Text => {
            if layer.font_size >= 72.0 {
                0
            } else if layer.font_size >= 48.0 {
                1
            } else {
                2
            }
        }
        LayerType::Rectangle | LayerType::Ellipse | LayerType::Star | LayerType::Path => 3,
        LayerType::Image | LayerType::Video => 5,
        _ => 4,
    }
}

fn apply_batch_auto_stagger(document: &mut Document, entries: &[BatchEntrance]) {
    if entries.len() < 2 {
        return;
    }
    let mut groups: BTreeMap<(String, i64), Vec<&BatchEntrance>> = BTreeMap::new();
    for entry in entries {
        groups
            .entry((entry.scene_id.clone(), entry.start_ms))
            .or_default()
            .push(entry);
    }
    for ((scene_id, _start_ms), mut group) in groups {
        if group.len() < 2 {
            continue;
        }
        // Only stagger when at least two distinct sibling layers share this start time.
        let unique_layers: HashSet<&str> = group.iter().map(|e| e.layer_id.as_str()).collect();
        if unique_layers.len() < 2 {
            continue;
        }
        let Some(scene) = document.scenes.iter_mut().find(|s| s.id == scene_id) else {
            continue;
        };
        group.sort_by_key(|e| (e.priority, e.position));
        let items: Vec<StaggerItem> = group
            .iter()
            .enumerate()
            .map(|(order_pos, e)| StaggerItem {
                key: format!("{}:{}", e.layer_id, e.anim_id),
                label: e.layer_id.clone(),
                position: order_pos,
                parts: vec![StaggerPart {
                    layer_id: e.layer_id.clone(),
                    animation_id: e.anim_id.clone(),
                    start: e.start_ms as f64 / 1000.0,
                    duration: Some(e.length),
                    length: e.length,
                }],
            })
            .collect();
        let desired_delay = 0.07;
        let mut plan = stagger_plan(
            &items,
            desired_delay,
            StaggerOrder::Timeline,
            0,
            scene.duration,
        );
        if plan.problem.is_some()
            && let Some(longest) = plan.longest_delay
            && longest > 0.0
        {
            plan = stagger_plan(
                &items,
                longest.min(desired_delay),
                StaggerOrder::Timeline,
                0,
                scene.duration,
            );
        }
        if plan.problem.is_some() || plan.changes.is_empty() {
            continue;
        }
        let orig_start = group[0].start_ms as f64 / 1000.0;
        for change in plan.changes {
            let delta = change.start - orig_start;
            if delta.abs() <= 1e-6 {
                continue;
            }
            if let Some(layer) = scene.layers.iter_mut().find(|l| l.id == change.layer_id) {
                for anim in &mut layer.animations {
                    if anim.id() == change.animation_id {
                        match anim {
                            Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                                t.start = change.start;
                            }
                            Animation::Show(v) | Animation::Hide(v) => v.start = change.start,
                            Animation::Effect(e) => e.start = change.start,
                            _ => {}
                        }
                    } else if let Animation::Show(v) = anim
                        && (v.start - orig_start).abs() <= 1e-3
                    {
                        // Shift companion `show_before_entrance` marker with the entrance.
                        v.start = change.start;
                    }
                }
            }
        }
    }
}

fn scene_bg_hex(scene: &Scene) -> Option<String> {
    match &scene.background {
        Paint::Solid(s) => parse_css_color(s).map(|_| s.clone()),
        Paint::Gradient(g) => g.stops.first().map(|s| s.color.clone()),
    }
}

fn role_scaled_font_size(role: Option<&str>, width: f64, height: f64) -> f64 {
    let base = match role.map(|r| r.to_ascii_lowercase()).as_deref() {
        Some("display") | Some("hero") => 128.0,
        Some("headline") | Some("title") => 88.0,
        Some("subhead") | Some("subtitle") => 64.0,
        Some("caption") | Some("label") | Some("eyebrow") => 30.0,
        _ => 44.0,
    };
    (base * frame_scale(width, height)).round().max(18.0)
}

fn layers_temporally_overlap(a: &Layer, b: &Layer, scene_dur: f64) -> bool {
    let span_of = |l: &Layer| -> (f64, f64) {
        if l.media_duration > 0.0 {
            (l.media_start, l.media_start + l.media_duration)
        } else {
            let mut s = f64::INFINITY;
            let mut e = f64::NEG_INFINITY;
            for anim in &l.animations {
                let st = anim.start();
                if st.is_finite() {
                    s = s.min(st);
                    e = e.max(
                        st + animation_playback_length(l, anim, None)
                            .unwrap_or(0.0)
                            .max(0.0),
                    );
                }
            }
            if s.is_finite() && e.is_finite() && e > s {
                (s, e)
            } else {
                (0.0, scene_dur.max(0.1))
            }
        }
    };
    let (a0, a1) = span_of(a);
    let (b0, b1) = span_of(b);
    a0 < b1 && b0 < a1
}

fn lookup_clip_duration(ctx: &OperationContext<'_>, src: &str) -> Option<f64> {
    if let Some(rec) = ctx.media_by_src.get(src)
        && let Some(d) = rec.duration
        && d > 0.0
    {
        return Some(d);
    }
    if let Some(id) = media_id_from_source(src)
        && let Some(rec) = ctx.media_by_id.get(&id)
        && let Some(d) = rec.duration
        && d > 0.0
    {
        return Some(d);
    }
    None
}

fn apply_smart_add_layer_defaults(
    added: &mut Layer,
    props: &Map<String, Value>,
    scene: &Scene,
    doc_id: &str,
    ctx: &OperationContext<'_>,
) {
    let palette = seeded_style_for_project(doc_id, &[], &[]);
    match added.layer_type {
        LayerType::Video | LayerType::Image => {
            if !props.contains_key("radius") {
                added.radius = 0.0;
            }
            let pos_omitted = !props.contains_key("x") && !props.contains_key("y");
            let size_omitted = !props.contains_key("width") && !props.contains_key("height");
            if pos_omitted && size_omitted {
                let src_w = props
                    .get("mediaWidth")
                    .or_else(|| added.extra.get("mediaWidth"))
                    .and_then(Value::as_f64);
                let src_h = props
                    .get("mediaHeight")
                    .or_else(|| added.extra.get("mediaHeight"))
                    .and_then(Value::as_f64);
                if let (Some(sw), Some(sh)) = (src_w, src_h)
                    && sw > 0.0
                    && sh > 0.0
                {
                    let focus = extract_focus_anchor(added);
                    let (x, y, w, h) = cover_box(sw, sh, scene.width, scene.height, focus, 1.0);
                    added.x = x;
                    added.y = y;
                    added.width = w;
                    added.height = h;
                } else {
                    added.x = 0.0;
                    added.y = 0.0;
                    added.width = scene.width;
                    added.height = scene.height;
                }
            }
            if added.layer_type == LayerType::Video
                && (!props.contains_key("mediaDuration") || added.media_duration <= 0.0)
            {
                let remaining_clip = lookup_clip_duration(ctx, &added.src)
                    .map(|cd| (cd - added.media_offset.max(0.0)).max(0.0))
                    .filter(|d| *d > 0.0);
                let max_scene_span = (scene.duration - added.media_start.max(0.0)).max(0.0);
                let bound = match (remaining_clip, max_scene_span > 0.0) {
                    (Some(rem), true) => Some(rem.min(max_scene_span)),
                    (Some(rem), false) => Some(rem),
                    (None, true) => Some(max_scene_span),
                    _ => None,
                };
                if let Some(limit) = bound {
                    added.media_duration = (limit * 1000.0).round() / 1000.0;
                }
            }
        }
        LayerType::Text => {
            if !props.contains_key("fill") {
                let bg_hex = scene_bg_hex(scene).unwrap_or_else(|| palette.bg.to_string());
                let best = best_contrast_fill(
                    &bg_hex,
                    &[
                        palette.text,
                        palette.muted,
                        palette.accent,
                        "#111113",
                        "#F6F6F4",
                    ],
                );
                added.fill = Paint::Solid(best);
            }
            if !props.contains_key("fontSize") {
                let role_str = match added.role {
                    Some(kino_schema::LayerRole::Hero) => Some("hero"),
                    Some(kino_schema::LayerRole::Headline) => Some("headline"),
                    Some(kino_schema::LayerRole::Subhead) => Some("subhead"),
                    Some(kino_schema::LayerRole::Caption) => Some("caption"),
                    Some(kino_schema::LayerRole::Label) => Some("label"),
                    Some(kino_schema::LayerRole::Body) => Some("body"),
                    _ => props
                        .get("role")
                        .or_else(|| added.extra.get("role"))
                        .and_then(Value::as_str),
                };
                added.font_size = role_scaled_font_size(role_str, scene.width, scene.height);
            }
        }
        LayerType::Rectangle | LayerType::Ellipse | LayerType::Star
            if !props.contains_key("fill") =>
        {
            let shape_count = scene
                .layers
                .iter()
                .filter(|l| {
                    matches!(
                        l.layer_type,
                        LayerType::Rectangle | LayerType::Ellipse | LayerType::Star
                    )
                })
                .count();
            let color = match (added.layer_type, shape_count % 3) {
                (LayerType::Star, _) => palette.accent2,
                (_, 0) => palette.accent,
                (_, 1) => palette.surface,
                _ => palette.accent2,
            };
            added.fill = Paint::Solid(color.to_string());
        }
        LayerType::Audio
            if !props.contains_key("animations")
                && added.animations.is_empty()
                && !added.src.is_empty()
                && added.volume >= 0.08 =>
        {
            if let Some((start, fade)) = tail_fade_place(added, scene.duration) {
                let mut tail =
                    make_volume_anim(TAIL_FADE, start, fade, "ease-out", added.volume, 0.0);
                // Volume moves added later may have the song low or silent by then: the fade
                // starts from the level it has there, never back up from full.
                if let Animation::Custom(tail) = &mut tail {
                    tail.from_current = Some(true);
                }
                added.animations.push(tail);
            }
        }
        LayerType::Camera => {
            let pos_omitted = !props.contains_key("x") && !props.contains_key("y");
            let size_omitted = !props.contains_key("width") && !props.contains_key("height");
            if pos_omitted && size_omitted {
                added.x = 0.0;
                added.y = 0.0;
                added.width = scene.width;
                added.height = scene.height;
            }
        }
        _ => {}
    }
}

fn place_new_text_without_overlap(added: &mut Layer, scene: &Scene) {
    let safe = safe_area(scene.width, scene.height);
    let occupied: Vec<BoundingBox> = scene
        .layers
        .iter()
        .filter(|other| {
            other.layer_type == LayerType::Text
                && other.visible
                && layers_temporally_overlap(added, other, scene.duration)
        })
        .map(|other| BoundingBox {
            x: other.x,
            y: other.y,
            width: other.width.max(1.0),
            height: other.height.max(1.0),
        })
        .collect();
    let (px, py) = place_without_overlap(
        safe.x,
        safe.y,
        added.width.max(1.0),
        added.height.max(1.0),
        &safe,
        &occupied,
        (16.0 * frame_scale(scene.width, scene.height))
            .round()
            .max(8.0),
    );
    added.x = px;
    added.y = py;
}

fn apply_single_operation(
    document: &mut Document,
    op_index: usize,
    op: &Map<String, Value>,
    ctx: &OperationContext<'_>,
    reports: &mut Vec<OperationReport>,
    batch_entrances: &mut Vec<BatchEntrance>,
) -> Result<(), OpsError> {
    let op_type = op.get("type").and_then(Value::as_str).ok_or_else(|| {
        OpsError::Operation("Each operation must have a string type.".to_string())
    })?;

    // ---- 1. Document-level operations (8) ----
    match op_type {
        "rename_project" => {
            let name = op.get("name").and_then(Value::as_str).ok_or_else(|| {
                OpsError::Operation("rename_project needs name: a string.".to_string())
            })?;
            document.name = name.to_string();
            return Ok(());
        }
        "update_project" => {
            apply_project_update(document, op.get("properties").and_then(Value::as_object))?;
            return Ok(());
        }
        "waive_check" => {
            let next = with_waiver(document.check_waivers.as_deref(), op)?;
            document.check_waivers = Some(next);
            return Ok(());
        }
        "unwaive_check" => {
            let next = without_waiver(document.check_waivers.as_deref(), op)?;
            document.check_waivers = if next.is_empty() { None } else { Some(next) };
            return Ok(());
        }
        "set_data" => {
            let (Some(name), Some(rows)) = (op.get("name").and_then(Value::as_str), op.get("rows"))
            else {
                return Err(OpsError::Operation(
                    "set_data needs name and rows: {name: \"bites\", rows: [[1.2, 300, 80], [1.9, 420, 95]]}; rows: null removes the list."
                        .to_string(),
                ));
            };
            return crate::data_lists::set_data(document, name, rows);
        }
        "set_code" => {
            let (Some(name), Some(code)) = (op.get("name").and_then(Value::as_str), op.get("code"))
            else {
                return Err(OpsError::Operation(
                    "set_code needs name and code: {name: \"ink\", code: \"fn ink(uv: vec2f) -> vec4f { ... }\"}; a program pulls it in with a line `//! use ink`, and code: null removes it."
                        .to_string(),
                ));
            };
            return crate::code_pieces::set_code(document, name, code);
        }
        "color_filter" => {
            let steps = color_filter_steps(document, op)?;
            let filtered = apply_operations(document, &steps, ctx)?;
            document.scenes = filtered.document.scenes;
            reports.extend(filtered.reports);
            return Ok(());
        }
        "add_scene" => {
            let (cx, cy) = next_scene_position(&document.scenes);
            let mut added = create_scene();
            added.canvas_x = Some(cx);
            added.canvas_y = Some(cy);

            // Smart defaults only for fields omitted in the op payload.
            let props = op.get("properties").and_then(Value::as_object);
            let has = |k: &str| props.is_some_and(|p| p.contains_key(k) && !p[k].is_null());
            let (default_w, default_h) = document
                .scenes
                .last()
                .map(|s| (s.width, s.height))
                .unwrap_or((1920.0, 1080.0));
            if !has("width") {
                added.width = default_w;
            }
            if !has("height") {
                added.height = default_h;
            }
            if !has("background") {
                let palette = seeded_style_for_project(&document.id, &[], &[]);
                added.background = Paint::Solid(palette.bg.to_string());
            }
            if let Some(fps_val) = props.and_then(|p| p.get("fps")).filter(|v| !v.is_null()) {
                let parsed = fps_val
                    .as_f64()
                    .and_then(FrameRate::from_f64)
                    .ok_or_else(|| OpsError::Operation("add_scene invalid fps.".to_string()))?;
                document.fps = Some(parsed);
            } else if document.fps.is_none() {
                document.fps = Some(FrameRate::FPS_30);
            }

            if let Some(props) = props {
                let mut val =
                    serde_json::to_value(&added).map_err(|e| OpsError::Operation(e.to_string()))?;
                if let Some(obj) = val.as_object_mut() {
                    for (k, v) in props {
                        if k == "fps" {
                            continue;
                        }
                        if v.is_null() {
                            obj.remove(k);
                        } else {
                            obj.insert(k.clone(), v.clone());
                        }
                    }
                }
                added = serde_json::from_value(val).map_err(|e| {
                    OpsError::Operation(format!("add_scene invalid properties: {e}"))
                })?;
            }
            if added.drift == Some(Value::Bool(false)) || added.drift == Some(Value::Null) {
                added.drift = None;
            }
            if let Some(prob) = background_animation_problem(&added)
                .or_else(|| scene_animation_problem(&added, &[]))
            {
                return Err(OpsError::Operation(prob));
            }
            // `index` is the place in the scene list; the end without one.
            let end = document.scenes.len();
            let index = op.get("index").and_then(Value::as_u64);
            let place = index.map_or(end, |index| (index as usize).min(end));
            document.scenes.insert(place, added);
            return Ok(());
        }
        "create_component_from_layers" => {
            let scene_id = op.get("sceneId").and_then(Value::as_str).ok_or_else(|| {
                OpsError::Operation("create_component_from_layers needs sceneId.".to_string())
            })?;
            let layer_ids =
                parse_layer_id_list(op.get("layerIds"), "create_component_from_layers")?;
            let name = op.get("name").and_then(Value::as_str);
            let comp_id = op.get("componentSceneId").and_then(Value::as_str);
            let inst_id = op.get("instanceId").and_then(Value::as_str);
            let res = create_component_from_layers(
                document, scene_id, &layer_ids, name, comp_id, inst_id, ctx.fonts,
            )?;
            document.scenes = res.document.scenes;
            return Ok(());
        }
        _ => {}
    }

    // ---- 2. Audio / caption / sequence operations (12) ----
    if is_audio_caption_op(op_type) {
        if let Some(rep) = apply_audio_caption_operation(document, op_type, op, ctx.fonts)? {
            reports.push(OperationReport {
                operation_index: Some(op_index),
                operation_type: op_type.to_string(),
                scene_id: op.get("sceneId").and_then(Value::as_str).map(String::from),
                report: rep,
            });
        }
        return Ok(());
    }

    // ---- 3. Scene-level operations (20) + Animation group ops (4) ----
    let scene_id = op
        .get("sceneId")
        .and_then(Value::as_str)
        .ok_or_else(|| OpsError::Operation("Scene undefined was not found.".to_string()))?
        .to_string();
    let scene_idx = document
        .scenes
        .iter()
        .position(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;

    match op_type {
        "duplicate_scene" => {
            let res = duplicate_scene_in_document(document, &scene_id)?;
            document.scenes = res.document.scenes;
            return Ok(());
        }
        "bulk_create" => {
            let delete_missing = match op.get("deleteMissing") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => {
                    return Err(OpsError::Operation(
                        "bulk_create deleteMissing must be true or false.".to_string(),
                    ));
                }
            };
            let has_csv = op.contains_key("csv");
            let has_rows = op.contains_key("rows");
            if has_csv == has_rows {
                return Err(OpsError::Operation(
                    "bulk_create needs either CSV text or rows including the header as the first row."
                        .to_string(),
                ));
            }
            let (header, rows) = if has_csv {
                let csv_str = op.get("csv").and_then(Value::as_str).ok_or_else(|| {
                    OpsError::Operation("bulk_create csv must be a string.".to_string())
                })?;
                let parsed = parse_csv(csv_str, None)?;
                (parsed.header, parsed.rows)
            } else {
                let raw_rows = op
                    .get("rows")
                    .and_then(Value::as_array)
                    .filter(|a| !a.is_empty())
                    .ok_or_else(|| {
                        OpsError::Operation(
                            "bulk_create rows must include the header as the first row."
                                .to_string(),
                        )
                    })?;
                let mut all_rows = Vec::with_capacity(raw_rows.len());
                for r in raw_rows {
                    let cells = r.as_array().ok_or_else(|| {
                        OpsError::Operation(
                            "bulk_create rows must be arrays of strings.".to_string(),
                        )
                    })?;
                    let mut row = Vec::with_capacity(cells.len());
                    for c in cells {
                        let s = c.as_str().ok_or_else(|| {
                            OpsError::Operation(
                                "bulk_create rows must contain only string cells.".to_string(),
                            )
                        })?;
                        row.push(s.to_string());
                    }
                    all_rows.push(row);
                }
                let header = all_rows.remove(0);
                (header, all_rows)
            };
            let plan = plan_bulk_create(document, &scene_id, &header, &rows, &ctx.media_by_src)?;
            let next = apply_bulk_create(document, &plan, &ctx.media_by_src, delete_missing)?;
            document.scenes = next.scenes;
            return Ok(());
        }
        "update_scene" => {
            let props = op
                .get("properties")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let prev_scene = document.scenes[scene_idx].clone();
            let mut val = serde_json::to_value(&document.scenes[scene_idx])
                .map_err(|e| OpsError::Operation(e.to_string()))?;

            let finish_opt = if let Some(fv) = props.get("finish") {
                Some(normalize_scene_finish_value(fv)?)
            } else {
                None
            };
            let letterbox_opt = if let Some(lv) = props.get("letterbox") {
                Some(normalize_letterbox_value(lv)?)
            } else {
                None
            };
            let shutter_opt = if let Some(sv) = props.get("shutterAngle") {
                Some(normalize_shutter_angle(Some(sv)).map_err(|e| {
                    let m = e.to_string();
                    OpsError::Operation(format!("update_scene properties.shutterAngle {m}"))
                })?)
            } else {
                None
            };

            if let Some(obj) = val.as_object_mut() {
                for (k, v) in &props {
                    if matches!(k.as_str(), "id" | "finish" | "letterbox" | "shutterAngle") {
                        continue;
                    }
                    if v.is_null() {
                        obj.remove(k);
                    } else {
                        obj.insert(k.clone(), v.clone());
                    }
                }
            }
            let mut updated: Scene = serde_json::from_value(val).map_err(|e| {
                OpsError::Operation(format!("update_scene invalid properties: {e}"))
            })?;
            updated.id = prev_scene.id.clone();
            if let Some(fin) = finish_opt {
                updated.finish = fin;
            }
            if let Some(lb) = letterbox_opt {
                updated.letterbox = lb;
            }
            if let Some(sh) = shutter_opt {
                updated.shutter_angle = sh;
            }
            if let Some(prob) = background_animation_problem(&updated)
                .or_else(|| scene_animation_problem(&updated, &prev_scene.layers))
            {
                return Err(OpsError::Operation(prob));
            }
            if props.contains_key("duration")
                && (updated.duration - prev_scene.duration).abs() > 1e-12
            {
                let fps = document.fps.map(|f| f.as_f64()).unwrap_or(30.0);
                let anims = follow_scene_length(&mut updated, prev_scene.duration, fps);
                for layer in &mut updated.layers {
                    let was = tail_fade_place(layer, prev_scene.duration);
                    carry_tail_fade(was, layer, updated.duration);
                }
                if !anims.is_empty() {
                    reports.push(OperationReport {
                        operation_index: Some(op_index),
                        operation_type: op_type.to_string(),
                        scene_id: Some(scene_id.clone()),
                        report: serde_json::json!({
                            "sceneLength": {
                                "was": prev_scene.duration,
                                "now": updated.duration,
                                "animations": anims,
                            }
                        }),
                    });
                }
            }
            document.scenes[scene_idx] = updated;
            return Ok(());
        }
        "create_component" => {
            document.scenes[scene_idx].is_component = true;
            return Ok(());
        }
        "insert_component" => {
            let comp_scene_id = op
                .get("componentSceneId")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    OpsError::Operation("insert_component needs componentSceneId.".to_string())
                })?;
            let source_scene = document
                .scenes
                .iter()
                .find(|s| s.id == comp_scene_id)
                .ok_or_else(|| {
                    OpsError::Operation(format!("Component scene {comp_scene_id} was not found."))
                })?
                .clone();
            let props = op
                .get("properties")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let inst_id = props
                .get("id")
                .and_then(Value::as_str)
                .map(String::from)
                .unwrap_or_else(|| uuid::Uuid::new_v4().to_string());
            let start = props
                .get("componentStart")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let mut instance = create_component_instance(&source_scene, inst_id, start)
                .map_err(|e| OpsError::Operation(e.to_string()))?;
            if !props.is_empty() {
                let mut filtered = props.clone();
                filtered.remove("id");
                filtered.remove("type");
                filtered.remove("width");
                filtered.remove("height");
                filtered.remove("componentSceneId");
                instance = apply_json_patch_to_layer(&instance, &filtered)?;
            }
            let scene_dur = document.scenes[scene_idx].duration;
            if let Some(prob) = animation_list_problem(&instance, &[], scene_dur) {
                return Err(OpsError::Operation(prob));
            }
            document.scenes[scene_idx].layers.push(instance);
            return Ok(());
        }
        "detach_component" => {
            let layer_id = op.get("layerId").and_then(Value::as_str).ok_or_else(|| {
                OpsError::Operation("detach_component needs layerId.".to_string())
            })?;
            let next = detach_component(document, &scene_id, layer_id, ctx.fonts)?;
            document.scenes = next.scenes;
            return Ok(());
        }
        "delete_scene" => {
            if document.scenes.len() == 1 {
                return Err(OpsError::Operation(
                    "A document needs at least one scene.".to_string(),
                ));
            }
            document.scenes.remove(scene_idx);
            return Ok(());
        }
        "add_layer" => {
            let lt_str = op
                .get("layerType")
                .and_then(Value::as_str)
                .ok_or_else(|| OpsError::Operation("add_layer needs layerType.".to_string()))?;
            let layer_type = LayerType::from_str_name(lt_str)
                .ok_or_else(|| OpsError::Operation(format!("Unsupported layerType: {lt_str}")))?;
            let raw_props = op
                .get("properties")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let mut props = if raw_props.contains_key("doodle") {
                with_doodle(&raw_props, &document.scenes[scene_idx], None)?
            } else {
                raw_props
            };
            let poses = props.remove("poses");

            let mut base = create_layer(layer_type);
            if let Some(custom_id) = props.get("id").and_then(Value::as_str) {
                base.id = custom_id.to_string();
            }
            normalize_phase5_layer_patch(Some(&base), &mut props, "add_layer")?;
            settle_stand(
                &document.scenes[scene_idx],
                Some(&base),
                &mut props,
                "add_layer",
            )?;
            validate_phase5_layer_fields(&[&base], Some(&props), "add_layer")?;
            let mut added = apply_json_patch_to_layer(&base, &props)?;
            crate::animations::steady_counter_digits(&mut added);
            apply_smart_add_layer_defaults(
                &mut added,
                &props,
                &document.scenes[scene_idx],
                &document.id,
                ctx,
            );
            added = fit_new_text(added, &props, &document.scenes[scene_idx], ctx.fonts);
            if added.layer_type == LayerType::Text
                && !props.contains_key("x")
                && !props.contains_key("y")
            {
                place_new_text_without_overlap(&mut added, &document.scenes[scene_idx]);
            }
            if let Some(ref pval) = poses {
                apply_poses(&mut added, pval)?;
            }
            validate_path_fill_rule(&[&added], Some(&props), "add_layer")?;
            validate_mask_fields(&[&added], Some(&props), "add_layer")?;
            validate_audio_cut_and_fx(&[&added], Some(&props), "add_layer")?;
            let scene_dur = document.scenes[scene_idx].duration;
            if let Some(prob) = animation_list_problem(&added, &[], scene_dur) {
                return Err(OpsError::Operation(prob));
            }

            // Footage goes under any status-line overlay on top of the stack.
            let layers = &mut document.scenes[scene_idx].layers;
            let mut at = layers.len();
            if matches!(added.layer_type, LayerType::Video | LayerType::Image) {
                while at > 0
                    && layers[at - 1]
                        .move_ref
                        .as_ref()
                        .is_some_and(|m| m.name == "status-line")
                {
                    at -= 1;
                }
            }
            layers.insert(at, added);
            return Ok(());
        }
        "align_layers" => {
            let layer_ids = parse_layer_id_list(op.get("layerIds"), "align_layers")?;
            let scene = &document.scenes[scene_idx];
            for id in &layer_ids {
                if !scene.layers.iter().any(|l| &l.id == id) {
                    return Err(OpsError::Operation(format!("Layer {id} was not found.")));
                }
            }
            let align = op.get("align").and_then(Value::as_str).unwrap_or("");
            if !ALIGNMENT_IDS.contains(&align) {
                return Err(OpsError::Operation(format!(
                    "align_layers needs align: one of {}.",
                    ALIGNMENT_IDS.join(", ")
                )));
            }
            if alignment_frame(scene, &layer_ids, &document.scenes, ctx.fonts).is_none() {
                return Err(OpsError::Operation(
                    "Audio layers have no position on the canvas to align.".to_string(),
                ));
            }
            let moves = align_layers(scene, &layer_ids, align, &document.scenes, ctx.fonts)?;
            let move_map: HashMap<String, Layer> =
                moves.into_iter().map(|m| (m.id.clone(), m)).collect();
            for layer in &mut document.scenes[scene_idx].layers {
                if let Some(moved) = move_map.get(&layer.id) {
                    layer.x = moved.x;
                    layer.y = moved.y;
                    layer.animations = moved.animations.clone();
                }
            }
            return Ok(());
        }
        "group_layers" => {
            let layer_ids = parse_layer_id_list(op.get("layerIds"), "group_layers")?;
            let name = match op.get("name") {
                None => None,
                Some(v) => {
                    let s = v
                        .as_str()
                        .filter(|s| !s.trim().is_empty() && s.chars().count() <= 256)
                        .ok_or_else(|| {
                            OpsError::Operation(
                                "group_layers name must be text of 1 to 256 characters."
                                    .to_string(),
                            )
                        })?;
                    Some(s)
                }
            };
            let group_id = match op.get("groupId") {
                None => None,
                Some(v) => {
                    let s = v.as_str().filter(|s| is_valid_id(s)).ok_or_else(|| {
                        OpsError::Operation(
                            "group_layers groupId must be 1 to 128 letters, digits, or . _ : - characters."
                                .to_string(),
                        )
                    })?;
                    Some(s)
                }
            };
            let grouped = group_layers(document, &scene_id, &layer_ids, name, group_id, ctx.fonts)?;
            document.scenes[scene_idx].layers = grouped.layers;
            return Ok(());
        }
        "create_mask" => {
            let arr = op
                .get("layerIds")
                .and_then(Value::as_array)
                .filter(|a| a.len() >= 2 && a.len() <= 5000)
                .ok_or_else(|| {
                    OpsError::Operation(
                        "create_mask needs layerIds: an array of 2 to 5000 layer IDs.".to_string(),
                    )
                })?;
            let mut layer_ids = Vec::with_capacity(arr.len());
            for v in arr {
                let s = v.as_str().ok_or_else(|| {
                    OpsError::Operation(
                        "create_mask needs layerIds: an array of 2 to 5000 layer IDs.".to_string(),
                    )
                })?;
                layer_ids.push(s.to_string());
            }
            let mask_layer_id = match op.get("maskLayerId") {
                None => None,
                Some(v) => Some(v.as_str().ok_or_else(|| {
                    OpsError::Operation(
                        "create_mask maskLayerId must be the ID of one of the layerIds."
                            .to_string(),
                    )
                })?),
            };
            let name = match op.get("name") {
                None => None,
                Some(v) => Some(
                    v.as_str()
                        .filter(|s| !s.trim().is_empty() && s.chars().count() <= 256)
                        .ok_or_else(|| {
                            OpsError::Operation(
                                "create_mask name must be text of 1 to 256 characters.".to_string(),
                            )
                        })?,
                ),
            };
            let group_id = match op.get("groupId") {
                None => None,
                Some(v) => Some(v.as_str().filter(|s| is_valid_id(s)).ok_or_else(|| {
                    OpsError::Operation(
                        "create_mask groupId must be 1 to 128 letters, digits, or . _ : - characters."
                            .to_string(),
                    )
                })?),
            };
            let mask_invert = match op.get("maskInvert") {
                None => None,
                Some(Value::Bool(b)) => Some(*b),
                Some(_) => {
                    return Err(OpsError::Operation(
                        "create_mask maskInvert must be true or false.".to_string(),
                    ));
                }
            };
            let mask_mode = match op.get("maskMode") {
                None => None,
                Some(Value::String(s)) if s == "luminance" => Some(MaskMode::Luminance),
                Some(Value::String(s)) if s == "alpha" => Some(MaskMode::Alpha),
                Some(_) => {
                    return Err(OpsError::Operation(
                        "create_mask maskMode must be \"luminance\" or \"alpha\".".to_string(),
                    ));
                }
            };

            let mut made = create_mask(
                document,
                &scene_id,
                &layer_ids,
                mask_layer_id,
                name,
                group_id,
                ctx.fonts,
            )?;
            if (mask_invert.is_some() || mask_mode.is_some())
                && let Some(grp) = made.layers.iter_mut().find(|l| l.id == made.group_id)
            {
                if let Some(inv) = mask_invert {
                    grp.mask_invert = Some(inv);
                }
                if let Some(mode) = mask_mode {
                    grp.mask_mode = Some(mode);
                }
            }
            document.scenes[scene_idx].layers = made.layers;
            return Ok(());
        }
        "remove_mask" => {
            let lid = op.get("layerId").and_then(Value::as_str).ok_or_else(|| {
                OpsError::Operation(
                    "remove_mask needs layerId: the ID of a mask group.".to_string(),
                )
            })?;
            let res = remove_masks(document, &scene_id, &[lid.to_string()], ctx.fonts)?;
            document.scenes[scene_idx].layers = res.layers;
            return Ok(());
        }
        "ungroup_layer" => {
            let lid = op.get("layerId").and_then(Value::as_str).ok_or_else(|| {
                OpsError::Operation(
                    "ungroup_layer needs layerId: the ID of a group layer.".to_string(),
                )
            })?;
            let res = ungroup_layers(document, &scene_id, &[lid.to_string()], ctx.fonts)?;
            document.scenes[scene_idx].layers = res.layers;
            return Ok(());
        }
        "reorder_layer" => {
            let lids = match op.get("layerId").and_then(Value::as_str) {
                Some(lid) => vec![lid.to_string()],
                None => parse_layer_id_list(op.get("layerIds"), "reorder_layer")?,
            };
            let target = match op.get("to") {
                Some(Value::String(s)) if ORDER_MOVES.contains(&s.as_str()) => match s.as_str() {
                    "front" => ReorderTarget::Front,
                    "back" => ReorderTarget::Back,
                    "forward" => ReorderTarget::Forward,
                    "backward" => ReorderTarget::Backward,
                    _ => unreachable!(),
                },
                Some(Value::Number(n)) if n.as_u64().is_some() => {
                    ReorderTarget::Index(n.as_u64().unwrap() as usize)
                }
                _ => {
                    return Err(OpsError::Operation(
                        "reorder_layer needs to: \"front\", \"back\", \"forward\", \"backward\", or a whole number (0 is the bottom of its group); or above or below: another layer."
                            .to_string(),
                    ));
                }
            };
            if let Some(next) = reorder_layers(&document.scenes[scene_idx].layers, &lids, &target)?
            {
                document.scenes[scene_idx].layers = next;
            }
            return Ok(());
        }
        "set_layer_flags" => {
            let layer_ids = parse_layer_id_list(op.get("layerIds"), "set_layer_flags")?;
            let visible = match op.get("visible") {
                None => None,
                Some(Value::Bool(b)) => Some(*b),
                Some(_) => {
                    return Err(OpsError::Operation(
                        "set_layer_flags visible must be true or false.".to_string(),
                    ));
                }
            };
            let locked = match op.get("locked") {
                None => None,
                Some(Value::Bool(b)) => Some(*b),
                Some(_) => {
                    return Err(OpsError::Operation(
                        "set_layer_flags locked must be true or false.".to_string(),
                    ));
                }
            };
            if visible.is_none() && locked.is_none() {
                return Err(OpsError::Operation(
                    "set_layer_flags needs visible, locked, or both: true or false.".to_string(),
                ));
            }
            if let Some(next) = set_layer_flags(
                &document.scenes[scene_idx].layers,
                &layer_ids,
                visible,
                locked,
            )? {
                document.scenes[scene_idx].layers = next;
            }
            return Ok(());
        }
        "move_layers" => {
            let layer_ids = parse_layer_id_list(op.get("layerIds"), "move_layers")?;
            let mask = match op.get("mask") {
                None => false,
                Some(Value::Bool(b)) => *b,
                Some(_) => {
                    return Err(OpsError::Operation(
                        "move_layers mask must be true or false.".to_string(),
                    ));
                }
            };
            let pos = op.get("position").and_then(Value::as_str).unwrap_or("");
            let target = match pos {
                "above" | "below" => {
                    let ref_id = op
                        .get("referenceId")
                        .and_then(Value::as_str)
                        .ok_or_else(|| {
                            OpsError::Operation(format!(
                                "move_layers with position \"{pos}\" needs referenceId: the layer to move next to."
                            ))
                        })?;
                    if pos == "above" {
                        MoveTarget::Above {
                            reference_id: ref_id.to_string(),
                        }
                    } else {
                        MoveTarget::Below {
                            reference_id: ref_id.to_string(),
                        }
                    }
                }
                "top" | "bottom" => {
                    let parent_id = match op.get("parentId") {
                        None | Some(Value::Null) => None,
                        Some(Value::String(s)) => Some(s.clone()),
                        Some(_) => {
                            return Err(OpsError::Operation(
                                "move_layers parentId must be the ID of a group, or null for the scene's top level."
                                    .to_string(),
                            ));
                        }
                    };
                    if pos == "top" {
                        MoveTarget::Top { parent_id }
                    } else {
                        MoveTarget::Bottom { parent_id }
                    }
                }
                _ => {
                    return Err(OpsError::Operation(
                        "move_layers needs position: \"above\" or \"below\" (with referenceId), or \"top\" or \"bottom\" (with parentId, or none for the top level)."
                            .to_string(),
                    ));
                }
            };
            if let Some(moved) =
                move_layers(document, &scene_id, &layer_ids, &target, ctx.fonts, mask)?
            {
                document.scenes[scene_idx].layers = moved.layers;
            }
            return Ok(());
        }
        "update_layers" => {
            let layer_ids = parse_layer_id_list(op.get("layerIds"), "update_layers")?;
            let mut props = op
                .get("properties")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    OpsError::Operation(
                        "update_layers needs properties: an object of layer properties, such as { \"opacity\": 0.5 }."
                            .to_string(),
                    )
                })?
                .clone();
            normalize_phase5_layer_patch(None, &mut props, "update_layers")?;
            if props.contains_key("stand") {
                let scene = &document.scenes[scene_idx];
                let mut settled: Option<Map<String, Value>> = None;
                for layer in scene.layers.iter().filter(|l| layer_ids.contains(&l.id)) {
                    let mut own = props.clone();
                    settle_stand(scene, Some(layer), &mut own, "update_layers")?;
                    if settled.as_ref().is_some_and(|first| *first != own) {
                        return Err(OpsError::Operation(
                            "update_layers stand: these layers stand on different things; change each with update_layer."
                                .to_string(),
                        ));
                    }
                    settled = Some(own);
                }
                props = settled.unwrap_or(props);
            }
            let old_layers: HashMap<String, Layer> = {
                let scene = &document.scenes[scene_idx];
                let mut selected_refs = Vec::with_capacity(layer_ids.len());
                let mut old_map = HashMap::new();
                for id in &layer_ids {
                    let l =
                        scene.layers.iter().find(|l| &l.id == id).ok_or_else(|| {
                            OpsError::Operation(format!("Layer {id} was not found."))
                        })?;
                    selected_refs.push(l);
                    old_map.insert(l.id.clone(), l.clone());
                }
                validate_path_fill_rule(&selected_refs, Some(&props), "update_layers")?;
                validate_mask_fields(&selected_refs, Some(&props), "update_layers")?;
                validate_audio_cut_and_fx(&selected_refs, Some(&props), "update_layers")?;
                validate_phase5_layer_fields(&selected_refs, Some(&props), "update_layers")?;
                old_map
            };

            let next_layers = edit_layers(
                &document.scenes[scene_idx].layers,
                &layer_ids,
                &props,
                &document.scenes,
                ctx.fonts,
            )?;
            document.scenes[scene_idx].layers = next_layers;

            let doc_snap = document.clone();
            let mut moved_reports = Vec::new();
            let sets_anims = props.contains_key("animations");
            let updated_ids: Vec<String> = old_layers.keys().cloned().collect();
            for layer in &mut document.scenes[scene_idx].layers {
                if let Some(before) = old_layers.get(&layer.id) {
                    moved_reports.extend(carry_presets(before, layer, Some(&doc_snap), ctx.fonts));
                    if !sets_anims {
                        moved_reports.extend(carry_volume(before, layer));
                        let dur = doc_snap.scenes[scene_idx].duration;
                        carry_tail_fade(tail_fade_place(before, dur), layer, dur);
                    }
                }
            }
            if !moved_reports.is_empty() {
                reports.push(OperationReport {
                    operation_index: Some(op_index),
                    operation_type: op_type.to_string(),
                    scene_id: Some(scene_id.clone()),
                    report: serde_json::json!({ "presetsMoved": moved_reports }),
                });
            }
            for id in updated_ids {
                if let Some(before) = old_layers.get(&id) {
                    let after = document.scenes[scene_idx]
                        .layers
                        .iter()
                        .find(|l| l.id == id)
                        .cloned();
                    if let Some(after) = after {
                        follow_clip_timing(&mut document.scenes[scene_idx], before, &after);
                    }
                }
            }
            return Ok(());
        }
        "update_animations" => {
            update_scene_animations(document, &scene_id, op, ctx.fonts)?;
            return Ok(());
        }
        "rename_animation" => {
            rename_scene_animation(document, &scene_id, op, ctx.fonts)?;
            return Ok(());
        }
        "stagger_animations" => {
            stagger_scene_animations(document, &scene_id, op, ctx.fonts)?;
            return Ok(());
        }
        _ => {}
    }

    if is_animation_group_op(op_type) {
        apply_animation_group_op(document, &scene_id, op_type, op)?;
        return Ok(());
    }

    // ---- 4. Layer-level operations (10) ----
    let layer_id = op
        .get("layerId")
        .and_then(Value::as_str)
        .ok_or_else(|| no_layer_named(op_type, &document.scenes[scene_idx].layers))?
        .to_string();
    let layer_idx = document.scenes[scene_idx]
        .layers
        .iter()
        .position(|l| l.id == layer_id)
        .ok_or_else(|| OpsError::Operation(format!("Layer {layer_id} was not found.")))?;

    match op_type {
        "frame_shot" => {
            if is_effectively_locked(&document.scenes[scene_idx].layers, &layer_id) {
                return Err(OpsError::Operation(
                    "Unlock this layer before framing it.".to_string(),
                ));
            }
            let size_obj = op.get("size").and_then(Value::as_object);
            let sw = size_obj
                .and_then(|s| s.get("width"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let sh = size_obj
                .and_then(|s| s.get("height"))
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let taken: HashSet<String> = document
                .scenes
                .iter()
                .flat_map(|s| s.layers.iter().map(|l| l.id.clone()))
                .collect();
            let shot = frame_shot(
                &document.scenes[scene_idx],
                &document.scenes[scene_idx].layers[layer_idx],
                sw,
                sh,
                &taken,
            )?;
            let updated = apply_json_patch_to_layer(
                &document.scenes[scene_idx].layers[layer_idx],
                &shot.patch,
            )?;
            document.scenes[scene_idx].layers[layer_idx] = updated;
            if let Some(backdrop) = shot.backdrop {
                document.scenes[scene_idx]
                    .layers
                    .insert(layer_idx, backdrop);
            }
            return Ok(());
        }
        "style_text_range" => {
            let layer = &document.scenes[scene_idx].layers[layer_idx];
            if layer.layer_type != LayerType::Text {
                return Err(OpsError::Operation(
                    "Select a text layer before styling a range.".to_string(),
                ));
            }
            if is_effectively_locked(&document.scenes[scene_idx].layers, &layer_id) {
                return Err(OpsError::Operation(
                    "Unlock this text layer before styling a range.".to_string(),
                ));
            }
            let has_text = op.contains_key("text");
            if has_text && (op.contains_key("start") || op.contains_key("end")) {
                return Err(OpsError::Operation(
                    "Choose offsets or a substring, not both.".to_string(),
                ));
            }
            let (start, end) = if has_text {
                let sub = op
                    .get("text")
                    .and_then(Value::as_str)
                    .filter(|s| !s.is_empty() && s.chars().count() <= 65_536)
                    .ok_or_else(|| {
                        OpsError::Operation(
                            "Choose a non-empty substring of at most 65,536 characters."
                                .to_string(),
                        )
                    })?;
                let byte_idx = layer.text.find(sub).ok_or_else(|| {
                    OpsError::Operation(
                        "That substring was not found in this text layer.".to_string(),
                    )
                })?;
                let s16 = kino_text::utf8_to_utf16_offset(&layer.text, byte_idx);
                let e16 = kino_text::utf8_to_utf16_offset(&layer.text, byte_idx + sub.len());
                (s16, e16)
            } else {
                let s = op.get("start").and_then(Value::as_u64);
                let e = op.get("end").and_then(Value::as_u64);
                match (s, e) {
                    (Some(sv), Some(ev)) if ev > sv => (sv as usize, ev as usize),
                    _ => {
                        return Err(OpsError::Operation(
                            "Choose a non-empty text range using integer UTF-16 offsets."
                                .to_string(),
                        ));
                    }
                }
            };
            let style_val = op.get("style").ok_or_else(|| {
                OpsError::Operation("style_text_range needs a style object.".to_string())
            })?;
            let next = apply_style_text_range(layer, start, end, style_val, ctx.fonts)?;
            document.scenes[scene_idx].layers[layer_idx] = next;
            return Ok(());
        }
        "replace_media" => {
            let media_id = op.get("mediaId").and_then(Value::as_str).unwrap_or("");
            let media = ctx
                .media_by_id
                .get(media_id)
                .filter(|m| m.id == media_id)
                .ok_or_else(|| {
                    OpsError::Operation(
                        "The uploaded media was not found. Import the file first.".to_string(),
                    )
                })?;
            let layer = &document.scenes[scene_idx].layers[layer_idx];
            let prev_media =
                media_id_from_source(&layer.src).and_then(|id| ctx.media_by_id.get(&id));
            let scene_dur = document.scenes[scene_idx].duration;
            let mut replacement =
                layer_with_replacement_media(layer, media, prev_media, scene_dur)?;
            carry_tail_fade(
                tail_fade_place(layer, scene_dur),
                &mut replacement,
                scene_dur,
            );
            assert_replacement_keeps_overrides(document, layer, &replacement)?;
            document.scenes[scene_idx].layers[layer_idx] = replacement;
            return Ok(());
        }
        "convert_to_shape" => {
            let converted = convert_layer_to_shape(&document.scenes[scene_idx].layers[layer_idx])?;
            document.scenes[scene_idx].layers[layer_idx] = converted;
            return Ok(());
        }
        "outline_text" => {
            let res =
                outline_text_layers(&document.scenes[scene_idx].layers[layer_idx], ctx.fonts)?;
            let mut replacement = Vec::with_capacity(2 + res.letters.len());
            replacement.push(res.hidden);
            replacement.push(res.group);
            replacement.extend(res.letters);
            document.scenes[scene_idx]
                .layers
                .splice(layer_idx..=layer_idx, replacement);
            return Ok(());
        }
        "set_component_overrides" => {
            let replace = op.get("replace").and_then(Value::as_bool).unwrap_or(false);
            let raw_ov = op
                .get("overrides")
                .and_then(Value::as_object)
                .ok_or_else(|| {
                    OpsError::Operation(
                        "set_component_overrides needs an overrides object.".to_string(),
                    )
                })?;
            let mut patch: BTreeMap<String, BTreeMap<String, Value>> = BTreeMap::new();
            for (path, entry_val) in raw_ov {
                let entry_obj = entry_val.as_object().ok_or_else(|| {
                    OpsError::Operation(format!(
                        "set_component_overrides entry for \"{path}\" must be an object."
                    ))
                })?;
                patch.insert(
                    path.clone(),
                    entry_obj
                        .iter()
                        .map(|(k, v)| (k.clone(), v.clone()))
                        .collect(),
                );
            }
            let scenes_by_id: HashMap<&str, &Scene> =
                document.scenes.iter().map(|s| (s.id.as_str(), s)).collect();
            let next_ov = component_overrides_with_patch(
                &document.scenes[scene_idx].layers[layer_idx],
                &scenes_by_id,
                &patch,
                replace,
            )?;
            document.scenes[scene_idx].layers[layer_idx].component_overrides = if next_ov.is_empty()
            {
                None
            } else {
                Some(next_ov)
            };
            return Ok(());
        }
        "reset_component_overrides" => {
            let layer = &mut document.scenes[scene_idx].layers[layer_idx];
            if layer.layer_type != LayerType::Component {
                return Err(OpsError::Operation(
                    "reset_component_overrides needs layerId: the ID of a component instance."
                        .to_string(),
                ));
            }
            let paths: Option<Vec<String>> = match op.get("componentPaths") {
                None | Some(Value::Null) => None,
                Some(Value::Array(arr)) => {
                    if arr.len() > kino_anim::MAX_OVERRIDES_PER_INSTANCE {
                        return Err(OpsError::Operation(format!(
                            "reset_component_overrides componentPaths must be null (reset everything) or an array of at most {} component paths.",
                            kino_anim::MAX_OVERRIDES_PER_INSTANCE
                        )));
                    }
                    let mut out = Vec::with_capacity(arr.len());
                    for item in arr {
                        let s = item.as_str().unwrap_or("");
                        if let Some(prob) = kino_anim::component_path_problem(s) {
                            return Err(OpsError::Operation(format!(
                                "reset_component_overrides: \"{s}\" is not a component path: it {prob}."
                            )));
                        }
                        out.push(s.to_string());
                    }
                    Some(out)
                }
                Some(_) => {
                    return Err(OpsError::Operation(format!(
                        "reset_component_overrides componentPaths must be null (reset everything) or an array of at most {} component paths.",
                        kino_anim::MAX_OVERRIDES_PER_INSTANCE
                    )));
                }
            };
            let next_ov =
                component_overrides_without(layer.component_overrides.as_ref(), paths.as_deref());
            layer.component_overrides = if next_ov.is_empty() {
                None
            } else {
                Some(next_ov)
            };
            return Ok(());
        }
        "update_layer" => {
            let raw_props = op
                .get("properties")
                .and_then(Value::as_object)
                .cloned()
                .unwrap_or_default();
            let before = document.scenes[scene_idx].layers[layer_idx].clone();
            let mut changes = if raw_props.contains_key("doodle") {
                with_doodle(&raw_props, &document.scenes[scene_idx], Some(&before))?
            } else {
                raw_props.clone()
            };
            let poses = changes.remove("poses");
            normalize_phase5_layer_patch(Some(&before), &mut changes, "update_layer")?;
            settle_stand(
                &document.scenes[scene_idx],
                Some(&before),
                &mut changes,
                "update_layer",
            )?;
            validate_path_fill_rule(&[&before], Some(&changes), "update_layer")?;
            validate_mask_fields(&[&before], Some(&changes), "update_layer")?;
            validate_audio_cut_and_fx(&[&before], Some(&changes), "update_layer")?;
            validate_phase5_layer_fields(&[&before], Some(&changes), "update_layer")?;

            // Merge font axes per axis (`mergeAxes`).
            if let Some(axes_val) = changes.get("axes").cloned()
                && let Some(axes_obj) = axes_val.as_object()
            {
                let mut patch_map: BTreeMap<String, Option<f64>> = BTreeMap::new();
                for (k, v) in axes_obj {
                    if v.is_null() {
                        patch_map.insert(k.clone(), None);
                    } else if let Some(n) = v.as_f64() {
                        patch_map.insert(k.clone(), Some(n));
                    } else {
                        return Err(OpsError::Operation(format!(
                            "update_layer axes.{k} must be a number or null."
                        )));
                    }
                }
                let existing = before.axes.clone().unwrap_or_default();
                let merged = merge_axes(&existing, &patch_map);
                let normalized = normalize_axes(&merged, false)
                    .map_err(|e| OpsError::Operation(e.to_string()))?;
                if normalized.is_empty() {
                    changes.insert("axes".to_string(), Value::Null);
                } else {
                    changes.insert(
                        "axes".to_string(),
                        serde_json::to_value(&normalized)
                            .map_err(|e| OpsError::Operation(e.to_string()))?,
                    );
                }
            }

            let patched_script = script_patch(&before, &changes)?;
            let btree: BTreeMap<String, Value> = patched_script
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect();
            let box_patched = box_style_patch(&before, &btree);
            let patch_map: Map<String, Value> = box_patched.into_iter().collect();

            let mut next = patch_text_layer(&before, &patch_map)?;
            if let Some(ref pval) = poses {
                apply_poses(&mut next, pval)?;
            }

            // Preserve fill_rule enum explicitly if set on path.
            if let Some(fr) = patch_map.get("fillRule").and_then(Value::as_str) {
                next.fill_rule = Some(if fr == "evenodd" {
                    FillRule::Evenodd
                } else {
                    FillRule::Nonzero
                });
            }

            let doc_snap = document.clone();
            let scene_dur = document.scenes[scene_idx].duration;
            if !raw_props.contains_key("animations") {
                carry_tail_fade(tail_fade_place(&before, scene_dur), &mut next, scene_dur);
                let mut moved = carry_presets(&before, &mut next, Some(&doc_snap), ctx.fonts);
                moved.extend(carry_volume(&before, &mut next));
                if !moved.is_empty() {
                    reports.push(OperationReport {
                        operation_index: Some(op_index),
                        operation_type: op_type.to_string(),
                        scene_id: Some(scene_id.clone()),
                        report: serde_json::json!({ "presetsMoved": moved }),
                    });
                }
            }

            if let Some(prob) = animation_list_problem(&next, &before.animations, scene_dur) {
                return Err(OpsError::Operation(prob));
            }
            let after_snap = next.clone();
            document.scenes[scene_idx].layers[layer_idx] = next;
            follow_clip_timing(&mut document.scenes[scene_idx], &before, &after_snap);
            return Ok(());
        }
        "delete_layer" => {
            let scene = &mut document.scenes[scene_idx];
            let mut deleted: HashSet<String> = HashSet::new();
            deleted.insert(layer_id);
            let mut changed = true;
            while changed {
                changed = false;
                for l in &scene.layers {
                    if l.parent_id
                        .as_ref()
                        .is_some_and(|pid| deleted.contains(pid))
                        && deleted.insert(l.id.clone())
                    {
                        changed = true;
                    }
                }
            }
            let gone: Vec<Layer> = scene
                .layers
                .iter()
                .filter(|l| deleted.contains(&l.id))
                .cloned()
                .collect();
            scene.layers.retain(|l| !deleted.contains(&l.id));
            if scene.moves.as_ref().is_some_and(|m| !m.is_empty()) {
                settle_deleted_moves(scene, &gone);
                let holds = |l: &Layer, id: &str| -> bool {
                    l.move_ref.as_ref().is_some_and(|m| m.instance == id)
                        || animation_tree_entries(&l.animations, false, true)
                            .unwrap_or_default()
                            .iter()
                            .any(|e| e.animation.id().starts_with(&format!("{id}.")))
                };
                if let Some(ref mut moves) = scene.moves {
                    moves.retain(|entry| {
                        !gone.iter().any(|l| holds(l, &entry.id))
                            || scene.layers.iter().any(|l| holds(l, &entry.id))
                    });
                }
            }
            return Ok(());
        }
        "add_animation" => {
            let scene_snap = document.scenes[scene_idx].clone();
            let fps = document.fps.map(|f| f.as_f64()).unwrap_or(30.0);
            let rhythm = document.rhythm.as_ref().map(|r| (r.bpm, r.offset));
            let cues = document.cues.as_deref().unwrap_or(&[]);
            let timing = build_timing_context_parts(fps, rhythm, cues, &scene_snap);
            let layer = &mut document.scenes[scene_idx].layers[layer_idx];
            let prev_ids: HashSet<String> = layer
                .animations
                .iter()
                .map(|a| a.id().to_string())
                .collect();
            if let Some(rep) = add_layer_animation_with_context(&scene_snap, layer, op, &timing)? {
                reports.push(OperationReport {
                    operation_index: Some(op_index),
                    operation_type: op_type.to_string(),
                    scene_id: Some(scene_id.clone()),
                    report: rep,
                });
            }
            let allow_stagger = op.get("autoStagger").and_then(Value::as_bool) != Some(false)
                && op.get("noStagger").and_then(Value::as_bool) != Some(true);
            if allow_stagger
                && let Some(new_anim) = layer
                    .animations
                    .iter()
                    .find(|a| !prev_ids.contains(a.id()) && matches!(a, Animation::In(_)))
            {
                let start_ms = (new_anim.start() * 1000.0).round() as i64;
                let len = animation_playback_length(layer, new_anim, ctx.fonts)
                    .unwrap_or(0.0)
                    .max(0.0);
                batch_entrances.push(BatchEntrance {
                    scene_id: scene_id.clone(),
                    layer_id: layer.id.clone(),
                    anim_id: new_anim.id().to_string(),
                    start_ms,
                    priority: semantic_stagger_priority(layer),
                    position: op_index,
                    length: len,
                });
            }
            return Ok(());
        }
        _ => {}
    }

    // ---- 5. Animation-level operations (2) ----
    let anim_id = op
        .get("animationId")
        .and_then(Value::as_str)
        .ok_or_else(|| OpsError::Operation("Animation undefined was not found.".to_string()))?
        .to_string();
    let found_anim = animation_tree_entries(
        &document.scenes[scene_idx].layers[layer_idx].animations,
        false,
        true,
    )
    .unwrap_or_default()
    .into_iter()
    .find(|e| e.animation.id() == anim_id)
    .map(|e| e.animation)
    .ok_or_else(|| OpsError::Operation(format!("Animation {anim_id} was not found.")))?;

    match op_type {
        "update_animation" => {
            update_layer_animation(document, &scene_id, &layer_id, &anim_id, op, ctx.fonts)?;
            Ok(())
        }
        "delete_animation" => {
            let pair = op.get("pair").and_then(Value::as_bool).unwrap_or(false);
            let moves = document.scenes[scene_idx].moves.clone();
            delete_layer_animation(
                moves.as_deref(),
                &mut document.scenes[scene_idx].layers[layer_idx],
                &found_anim,
                pair,
            )?;
            Ok(())
        }
        other => Err(OpsError::Operation(format!(
            "Unsupported editing operation: {other}"
        ))),
    }
}

/// Apply a batch of up to 1000 transactional editing operations to `source`.
///
/// Auto-follows board and scene length, prunes stale check waivers, validates and normalizes via
/// `kino_schema::parse_document_value`, and refreshes `follow`/`audio` behavior links.
pub fn apply_operations(
    source: &Document,
    operations: &[Value],
    ctx: &OperationContext<'_>,
) -> Result<ApplyResult, OpsError> {
    if operations.len() > 1000 {
        return Err(OpsError::Operation(
            "Provide an array of at most 1000 editing operations.".to_string(),
        ));
    }

    let mut document = source.clone();
    let mut reports: Vec<OperationReport> = Vec::new();
    let board_before = board_span_before(&document);
    let lengths_before: HashMap<String, f64> = document
        .scenes
        .iter()
        .map(|s| (s.id.clone(), s.duration))
        .collect();

    let mut batch_entrances: Vec<BatchEntrance> = Vec::new();
    for (op_index, given) in operations.iter().enumerate() {
        let given = crate::data_lists::keep_rows(&mut document, given)?;
        let given = crate::carry(document.code_pieces.as_ref(), given)?;
        for expanded in song_piece_operations(&document, &given) {
            let obj = expanded.as_object().ok_or_else(|| {
                OpsError::Operation("Each operation must be an object.".to_string())
            })?;
            apply_single_operation(
                &mut document,
                op_index,
                obj,
                ctx,
                &mut reports,
                &mut batch_entrances,
            )?;
        }
    }
    apply_batch_auto_stagger(&mut document, &batch_entrances);

    if let Some(bf) = follow_board_length(&mut document, board_before.as_ref()) {
        reports.push(OperationReport {
            operation_index: None,
            operation_type: "board_follow".to_string(),
            scene_id: None,
            report: serde_json::json!({ "boardFollow": bf }),
        });
    }

    let fps = document.fps.map(|f| f.as_f64()).unwrap_or(30.0);
    for scene in &mut document.scenes {
        if let Some(&was) = lengths_before.get(&scene.id)
            && let Some(lf) = follow_last_layers(scene, was, fps)
        {
            let mut obj = lf.as_object().cloned().unwrap_or_default();
            obj.insert("was".to_string(), Value::from(was));
            obj.insert("now".to_string(), Value::from(scene.duration));
            reports.push(OperationReport {
                operation_index: None,
                operation_type: "layer_follow".to_string(),
                scene_id: Some(scene.id.clone()),
                report: serde_json::json!({ "layerFollow": Value::Object(obj) }),
            });
        }
    }

    if document
        .check_waivers
        .as_ref()
        .is_some_and(|w| !w.is_empty())
    {
        let kept = kept_waivers(source, &document);
        document.check_waivers = if kept.is_empty() { None } else { Some(kept) };
    }

    crate::code_pieces::settle(&mut document);
    let normalized_val = serde_json::to_value(&document)
        .map_err(|e| OpsError::Operation(format!("Failed to serialize document: {e}")))?;
    let mut parsed = parse_document_value(normalized_val)?;
    let sound_opt = if ctx.sound_levels.is_empty() {
        None
    } else {
        Some(&ctx.sound_levels)
    };
    refresh_behavior_links(&mut parsed, sound_opt)?;
    if !ctx.programs_later {
        crate::programs::check_programs(source, &parsed)?;
    }

    Ok(ApplyResult {
        document: parsed,
        reports,
    })
}
