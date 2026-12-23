//! Full document parsing, validation, and normalization pipeline (`parse_document`).

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::OnceLock;

use regex_lite::Regex;
use serde_json::{Map, Value};

use crate::SchemaError;
use crate::animation::EasingSpec;
use crate::board::normalize_board_value;
use crate::document::Document;
use crate::fps::{FPS_HELP, FrameRate};
use crate::layer::{LayerType, create_layer_with_id};
use crate::limits::{
    DOCUMENT_VERSION, HIGHPASS_MAX, HIGHPASS_MIN, LETTER_SPACING_LIMIT, LETTERBOX_MAX,
    LETTERBOX_MIN, LINE_HEIGHT_MAX, LINE_HEIGHT_MIN, LOWPASS_MIN, LOWPASS_OPEN,
    MAX_ANIMATION_GROUP_DEPTH, MAX_ANIMATION_KEYS, MAX_ANIMATIONS_PER_LAYER, MAX_ANIMATIONS_TOTAL,
    MAX_ASSERTIONS, MAX_BEND_KNOTS, MAX_BEND_SPEED, MAX_BRANDS, MAX_CANVAS_COORDINATE,
    MAX_CLIP_LINKS, MAX_COMPONENT_DEPTH, MAX_COMPONENT_PATH_SEGMENTS, MAX_COORDINATE, MAX_CUES,
    MAX_DIMENSION, MAX_DOCUMENT_BYTES, MAX_LAYERS_PER_SCENE, MAX_LAYERS_TOTAL,
    MAX_MEDIA_FRAME_RATE, MAX_MEDIA_SECONDS, MAX_MEDIA_SPEED, MAX_MOVES,
    MAX_OVERRIDES_PER_DOCUMENT, MAX_OVERRIDES_PER_INSTANCE, MAX_PIN_SAMPLES, MAX_PLAYBACK_WINDOWS,
    MAX_RESTS, MAX_SCENES, MAX_SHUTTER_ANGLE, MAX_STACKED_SHADOWS, MAX_STACKED_STROKES,
    MAX_STRING_LENGTH, MAX_TEMPLATE_FIELDS, MAX_TEXT_STYLE_RANGES, MAX_TIME, MAX_TRACKS,
    MAX_VOLUME, MAX_WAIVERS, MIN_MEDIA_FRAME_RATE, MIN_MEDIA_SPEED, MORPH_MAX, MORPH_MIN,
    PERSPECTIVE_MAX, PERSPECTIVE_MIN, SCENE_GAP, SHADOW_BLUR_LIMIT, SHADOW_OFFSET_LIMIT,
    SOURCE_MAX_COUNT, SOURCE_MAX_NAME, SOURCE_MAX_TEXT, TILT_LIMIT,
};
use crate::migrate::{migrate_document_value, strip_legacy_overrides_from_entry};
use crate::recording::validate_recording_value;
use crate::validate::{
    blend_mode_regex, is_valid_id, normalize_paint_value, require_array, require_bool,
    require_color, require_font_source, require_id, require_integer, require_number,
    require_object, require_string, script_url_regex, validate_json_tree,
};

struct Counters {
    scene_ids: HashSet<String>,
    layer_ids: HashSet<String>,
    animation_ids: HashSet<String>,
    layers: usize,
    animations: usize,
}

impl Counters {
    fn new() -> Self {
        Self {
            scene_ids: HashSet::new(),
            layer_ids: HashSet::new(),
            animation_ids: HashSet::new(),
            layers: 0,
            animations: 0,
        }
    }
}

/// Parse, validate, migrate (v1 -> v6), and normalize a kino JSON document string.
pub fn parse_document(input: &str) -> Result<Document, SchemaError> {
    if input.len() > MAX_DOCUMENT_BYTES {
        return Err(SchemaError::validation(
            "document",
            format!("text exceeds {MAX_DOCUMENT_BYTES} bytes"),
        ));
    }
    let raw: Value = serde_json::from_str(input)?;
    parse_document_value(raw)
}

/// Validate, migrate (v1 -> v6), and normalize an already-parsed JSON document `Value`.
pub fn parse_document_value(raw: Value) -> Result<Document, SchemaError> {
    // Enforce node, depth, string size, finite/bounded number, and unsafe key checks BEFORE migration.
    validate_json_tree(&raw)?;

    let mut migrated = migrate_document_value(raw);
    let doc = migrated
        .as_object_mut()
        .ok_or_else(|| SchemaError::validation("document", "must be an object"))?;

    let version = doc.get("version").and_then(Value::as_u64);
    if version != Some(u64::from(DOCUMENT_VERSION)) {
        return Err(SchemaError::validation(
            "document.version",
            format!("must be {DOCUMENT_VERSION}"),
        ));
    }

    let doc_id = require_id(doc.get("id"), "document.id")?;
    let doc_name = require_string(doc.get("name"), "document.name", 256)?;
    doc.insert("id".to_string(), Value::String(doc_id));
    doc.insert("name".to_string(), Value::String(doc_name));

    let raw_scenes = match doc.remove("scenes") {
        Some(Value::Array(arr)) => {
            if arr.len() > MAX_SCENES {
                return Err(SchemaError::validation(
                    "document.scenes",
                    format!("cannot contain more than {MAX_SCENES} items"),
                ));
            }
            arr
        }
        _ => {
            return Err(SchemaError::validation(
                "document.scenes",
                "must be an array",
            ));
        }
    };

    let mut counters = Counters::new();
    let mut scenes = Vec::with_capacity(raw_scenes.len());
    for (index, raw_scene) in raw_scenes.into_iter().enumerate() {
        scenes.push(normalize_scene_value(raw_scene, index, &mut counters)?);
    }

    // Materialize scene artboard positions.
    materialize_scene_positions(&mut scenes)?;

    // Validate components, nesting depth, cycle detection, and componentOverrides.
    validate_components(&mut scenes)?;

    doc.insert("scenes".to_string(), Value::Array(scenes));

    // Document-level quality fields, shutterAngle, brands, board, sources, fps.
    normalize_quality_document_fields(doc)?;
    crate::data_lists::normalize_data_lists(doc)?;
    normalize_code_pieces(doc)?;
    normalize_shutter_angle(doc, "document.shutterAngle")?;
    if let Some(Value::Array(scenes_arr)) = doc.get_mut("scenes") {
        for (idx, s) in scenes_arr.iter_mut().enumerate() {
            if let Some(so) = s.as_object_mut() {
                normalize_shutter_angle(so, &format!("document.scenes[{idx}].shutterAngle"))?;
            }
        }
    }
    normalize_brands(doc)?;
    normalize_board_value(doc).map_err(|msg| SchemaError::validation("document.board", msg))?;
    normalize_sources(doc);

    if let Some(fps_val) = doc.get("fps") {
        if fps_val.is_null() {
            doc.remove("fps");
        } else {
            let fps = FrameRate::from_value(fps_val)
                .ok_or_else(|| SchemaError::validation("document.fps", FPS_HELP))?;
            doc.insert("fps".to_string(), serde_json::to_value(fps)?);
        }
    }

    Ok(serde_json::from_value(migrated)?)
}

fn materialize_scene_positions(scenes: &mut [Value]) -> Result<(), SchemaError> {
    if scenes.is_empty() {
        return Ok(());
    }
    let first_y = scenes[0]
        .get("canvasY")
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let first_h = scenes[0]
        .get("height")
        .and_then(Value::as_f64)
        .unwrap_or(360.0);
    let center_y = first_y + first_h / 2.0;

    let mut right = 0.0_f64;
    for (index, scene) in scenes.iter_mut().enumerate() {
        let obj = scene.as_object_mut().expect("scene is object");
        let w = obj.get("width").and_then(Value::as_f64).unwrap_or(640.0);
        let h = obj.get("height").and_then(Value::as_f64).unwrap_or(360.0);
        let left = obj.get("canvasX").and_then(Value::as_f64).unwrap_or(right);
        let top = obj
            .get("canvasY")
            .and_then(Value::as_f64)
            .unwrap_or(center_y - h / 2.0);
        right = right.max(left + w + SCENE_GAP);
        let checked_x = require_number(
            Some(&serde_json::json!(left)),
            &format!("document.scenes[{index}].canvasX"),
            -MAX_CANVAS_COORDINATE,
            MAX_CANVAS_COORDINATE,
        )?;
        let checked_y = require_number(
            Some(&serde_json::json!(top)),
            &format!("document.scenes[{index}].canvasY"),
            -MAX_CANVAS_COORDINATE,
            MAX_CANVAS_COORDINATE,
        )?;
        obj.insert("canvasX".to_string(), serde_json::json!(checked_x));
        obj.insert("canvasY".to_string(), serde_json::json!(checked_y));
    }
    Ok(())
}

fn normalize_scene_value(
    raw: Value,
    index: usize,
    counters: &mut Counters,
) -> Result<Value, SchemaError> {
    let path = format!("document.scenes[{index}]");
    let raw_obj = require_object(&raw, &path)?;

    let mut scene = Map::new();
    scene.insert(
        "name".to_string(),
        Value::String(format!("Scene {}", index + 1)),
    );
    scene.insert("width".to_string(), serde_json::json!(640.0));
    scene.insert("height".to_string(), serde_json::json!(360.0));
    scene.insert("duration".to_string(), serde_json::json!(4.0));
    scene.insert(
        "background".to_string(),
        Value::String("#ffffff".to_string()),
    );
    scene.insert("backgroundEnabled".to_string(), Value::Bool(true));
    scene.insert("backgroundAnimations".to_string(), Value::Array(Vec::new()));
    scene.insert("isComponent".to_string(), Value::Bool(false));
    scene.insert("aspectLocked".to_string(), Value::Bool(false));
    scene.insert("layers".to_string(), Value::Array(Vec::new()));
    for (k, v) in raw_obj {
        scene.insert(k.clone(), v.clone());
    }

    let id = require_id(scene.get("id"), &format!("{path}.id"))?;
    if !counters.scene_ids.insert(id.clone()) {
        return Err(SchemaError::validation(
            format!("{path}.id"),
            format!("duplicate scene ID \"{id}\""),
        ));
    }
    scene.insert("id".to_string(), Value::String(id));

    if let Some(bv) = raw_obj.get("bulkVariant") {
        let bv_path = format!("{path}.bulkVariant");
        let bvo = require_object(bv, &bv_path)?;
        let base_scene_id = require_id(bvo.get("baseSceneId"), &format!("{bv_path}.baseSceneId"))?;
        let key = require_string(bvo.get("key"), &format!("{bv_path}.key"), 256)?
            .trim()
            .to_string();
        if key.is_empty() || key.len() > 128 {
            return Err(SchemaError::validation(
                format!("{bv_path}.key"),
                "must contain 1 to 128 non-whitespace characters",
            ));
        }
        let instance_id = require_id(bvo.get("instanceId"), &format!("{bv_path}.instanceId"))?;
        scene.insert(
            "bulkVariant".to_string(),
            serde_json::json!({
                "baseSceneId": base_scene_id,
                "key": key,
                "instanceId": instance_id,
            }),
        );
    }

    let name = require_string(scene.get("name"), &format!("{path}.name"), 256)?;
    scene.insert("name".to_string(), Value::String(name));
    let aspect_locked = require_bool(scene.get("aspectLocked"), &format!("{path}.aspectLocked"))?;
    scene.insert("aspectLocked".to_string(), Value::Bool(aspect_locked));

    for key in ["canvasX", "canvasY"] {
        if let Some(val) = raw_obj.get(key) {
            let n = require_number(
                Some(val),
                &format!("{path}.{key}"),
                -MAX_CANVAS_COORDINATE,
                MAX_CANVAS_COORDINATE,
            )?;
            scene.insert(key.to_string(), serde_json::json!(n));
        }
    }

    let width = require_number(
        scene.get("width"),
        &format!("{path}.width"),
        1.0,
        MAX_DIMENSION,
    )?;
    let height = require_number(
        scene.get("height"),
        &format!("{path}.height"),
        1.0,
        MAX_DIMENSION,
    )?;
    let duration = require_number(
        scene.get("duration"),
        &format!("{path}.duration"),
        0.001,
        MAX_TIME,
    )?;
    let background = normalize_paint_value(
        scene.get("background").unwrap_or(&Value::Null),
        &format!("{path}.background"),
    )?;
    let bg_enabled = require_bool(
        scene.get("backgroundEnabled"),
        &format!("{path}.backgroundEnabled"),
    )?;
    scene.insert("width".to_string(), serde_json::json!(width));
    scene.insert("height".to_string(), serde_json::json!(height));
    scene.insert("duration".to_string(), serde_json::json!(duration));
    scene.insert("background".to_string(), background);
    scene.insert("backgroundEnabled".to_string(), Value::Bool(bg_enabled));

    normalize_quality_scene_fields(&mut scene, &path)?;
    normalize_scene_finish(&mut scene, &path)?;
    normalize_scene_letterbox(&mut scene, &path)?;
    normalize_block_scene_fields(&mut scene, &path)?;
    normalize_scene_tracks(&mut scene, &path)?;

    // Background animations
    let bg_anims = require_array(
        scene.get("backgroundAnimations").unwrap_or(&Value::Null),
        &format!("{path}.backgroundAnimations"),
        MAX_ANIMATIONS_PER_LAYER,
    )?
    .clone();
    counters.animations += bg_anims.len();
    if counters.animations > MAX_ANIMATIONS_TOTAL {
        return Err(SchemaError::validation(
            &path,
            format!("document cannot contain more than {MAX_ANIMATIONS_TOTAL} animations"),
        ));
    }
    let before_bg_ids = counters.animation_ids.len();
    let mut normalized_bg_anims = Vec::with_capacity(bg_anims.len());
    for (anim_idx, anim) in bg_anims.into_iter().enumerate() {
        normalized_bg_anims.push(normalize_animation_value(
            anim,
            &format!("{path}.backgroundAnimations[{anim_idx}]"),
            &mut counters.animation_ids,
            "rectangle",
            0,
            0.0,
        )?);
    }
    if counters.animation_ids.len() - before_bg_ids > MAX_ANIMATIONS_PER_LAYER {
        return Err(SchemaError::validation(
            format!("{path}.backgroundAnimations"),
            format!(
                "cannot contain more than {MAX_ANIMATIONS_PER_LAYER} operations including group members"
            ),
        ));
    }
    scene.insert(
        "backgroundAnimations".to_string(),
        Value::Array(normalized_bg_anims),
    );

    let is_component = require_bool(scene.get("isComponent"), &format!("{path}.isComponent"))?;
    scene.insert("isComponent".to_string(), Value::Bool(is_component));
    if let Some(cp) = scene.get("componentPlayback")
        && !matches!(cp.as_str(), Some("content" | "scene"))
    {
        return Err(SchemaError::validation(
            format!("{path}.componentPlayback"),
            "must be content or scene",
        ));
    }

    let raw_layers = require_array(
        scene.get("layers").unwrap_or(&Value::Null),
        &format!("{path}.layers"),
        MAX_LAYERS_PER_SCENE,
    )?
    .clone();
    let mut layers = Vec::with_capacity(raw_layers.len());
    for (layer_idx, raw_layer) in raw_layers.into_iter().enumerate() {
        layers.push(normalize_layer_value(
            raw_layer,
            &format!("{path}.layers[{layer_idx}]"),
            counters,
        )?);
    }
    validate_layer_parents(&layers, &path)?;
    scene.insert("layers".to_string(), Value::Array(layers));

    Ok(Value::Object(scene))
}

fn validate_layer_parents(layers: &[Value], path: &str) -> Result<(), SchemaError> {
    let mut by_id: HashMap<&str, (&str, Option<&str>)> = HashMap::with_capacity(layers.len());
    for layer in layers {
        let id = layer.get("id").and_then(Value::as_str).unwrap_or("");
        let ty = layer.get("type").and_then(Value::as_str).unwrap_or("");
        let pid = layer.get("parentId").and_then(Value::as_str);
        by_id.insert(id, (ty, pid));
    }
    for layer in layers {
        let id = layer.get("id").and_then(Value::as_str).unwrap_or("");
        let Some(pid) = layer.get("parentId").and_then(Value::as_str) else {
            continue;
        };
        let Some(&(parent_type, _)) = by_id.get(pid) else {
            return Err(SchemaError::validation(
                format!("{path}.layers.{id}.parentId"),
                format!("references missing layer \"{pid}\""),
            ));
        };
        if parent_type != "group" {
            return Err(SchemaError::validation(
                format!("{path}.layers.{id}.parentId"),
                "must reference a group layer",
            ));
        }
    }
    let mut visited: HashSet<&str> = HashSet::new();
    for layer in layers {
        let id = layer.get("id").and_then(Value::as_str).unwrap_or("");
        let mut current = Some(id);
        let mut chain: HashSet<&str> = HashSet::new();
        while let Some(cur) = current {
            let Some(&(_, next_pid)) = by_id.get(cur) else {
                break;
            };
            let Some(pid) = next_pid else {
                break;
            };
            if !chain.insert(cur) {
                return Err(SchemaError::validation(
                    format!("{path}.layers.{id}.parentId"),
                    "group hierarchy contains a cycle",
                ));
            }
            if visited.contains(cur) {
                break;
            }
            current = Some(pid);
        }
        visited.extend(chain);
    }
    Ok(())
}

fn normalize_layer_value(
    raw: Value,
    path: &str,
    counters: &mut Counters,
) -> Result<Value, SchemaError> {
    let raw_obj = require_object(&raw, path)?;
    let type_str = raw_obj
        .get("type")
        .and_then(Value::as_str)
        .ok_or_else(|| SchemaError::validation(format!("{path}.type"), "unsupported layer type"))?;
    let layer_type = LayerType::from_str_name(type_str).ok_or_else(|| {
        SchemaError::validation(
            format!("{path}.type"),
            format!("unsupported layer type \"{type_str}\""),
        )
    })?;

    // Start from canonical layerDefaults(type) then overlay all fields from raw (preserving unknown fields).
    let default_layer = create_layer_with_id(layer_type, "");
    let mut layer = serde_json::to_value(&default_layer)?
        .as_object()
        .cloned()
        .expect("default layer is object");
    for (k, v) in raw_obj {
        layer.insert(k.clone(), v.clone());
    }
    layer.insert("type".to_string(), Value::String(type_str.to_string()));
    layer.remove("_textClips");

    // inactiveBoxStyles validation
    if let Some(ibs) = raw_obj.get("inactiveBoxStyles") {
        let styles = require_array(ibs, &format!("{path}.inactiveBoxStyles"), 3)?;
        let allowed: Vec<&str> = layer_type
            .legacy_box_styles()
            .iter()
            .map(|s| match s {
                crate::layer::BoxStyleKind::Fill => "fill",
                crate::layer::BoxStyleKind::Stroke => "stroke",
                crate::layer::BoxStyleKind::Corners => "corners",
            })
            .collect();
        let mut seen = HashSet::new();
        for style in styles {
            let s = style.as_str().unwrap_or("");
            if !allowed.contains(&s) || !seen.insert(s) {
                return Err(SchemaError::validation(
                    format!("{path}.inactiveBoxStyles"),
                    "must list distinct previously unused fill, stroke, or corners styles for this layer type",
                ));
            }
        }
        if styles.is_empty() {
            layer.remove("inactiveBoxStyles");
        }
    }

    if let Some(lso) = raw_obj.get("legacyStyleOverrides")
        && (layer_type != LayerType::Component || lso.as_bool() != Some(true))
    {
        return Err(SchemaError::validation(
            format!("{path}.legacyStyleOverrides"),
            "is only a migration marker on component instances",
        ));
    }

    // Key legacy normalization: missing mediaFreeze -> "both" on video layers, null -> "none".
    match raw_obj.get("mediaFreeze") {
        None => {
            layer.insert(
                "mediaFreeze".to_string(),
                Value::String(
                    if layer_type == LayerType::Video {
                        "both"
                    } else {
                        "none"
                    }
                    .to_string(),
                ),
            );
        }
        Some(Value::Null) => {
            layer.insert("mediaFreeze".to_string(), Value::String("none".to_string()));
        }
        Some(_) => {}
    }

    let id = require_id(layer.get("id"), &format!("{path}.id"))?;
    if !counters.layer_ids.insert(id.clone()) {
        return Err(SchemaError::validation(
            format!("{path}.id"),
            format!("duplicate layer ID \"{id}\""),
        ));
    }
    counters.layers += 1;
    if counters.layers > MAX_LAYERS_TOTAL {
        return Err(SchemaError::validation(
            path,
            format!("document cannot contain more than {MAX_LAYERS_TOTAL} layers"),
        ));
    }
    layer.insert("id".to_string(), Value::String(id));

    let name = require_string(layer.get("name"), &format!("{path}.name"), 256)?;
    layer.insert("name".to_string(), Value::String(name));
    match layer.get("parentId") {
        None | Some(Value::Null) => {
            layer.insert("parentId".to_string(), Value::Null);
        }
        Some(val) => {
            let pid = require_id(Some(val), &format!("{path}.parentId"))?;
            layer.insert("parentId".to_string(), Value::String(pid));
        }
    }

    // Geometry & transform
    require_number(
        layer.get("x"),
        &format!("{path}.x"),
        -MAX_COORDINATE,
        MAX_COORDINATE,
    )?;
    require_number(
        layer.get("y"),
        &format!("{path}.y"),
        -MAX_COORDINATE,
        MAX_COORDINATE,
    )?;
    require_number(
        layer.get("width"),
        &format!("{path}.width"),
        0.001,
        MAX_DIMENSION,
    )?;
    require_number(
        layer.get("height"),
        &format!("{path}.height"),
        0.001,
        MAX_DIMENSION,
    )?;
    require_number(
        layer.get("rotation"),
        &format!("{path}.rotation"),
        -360_000.0,
        360_000.0,
    )?;
    require_number(
        layer.get("scaleX"),
        &format!("{path}.scaleX"),
        -1_000.0,
        1_000.0,
    )?;
    require_number(
        layer.get("scaleY"),
        &format!("{path}.scaleY"),
        -1_000.0,
        1_000.0,
    )?;
    require_number(
        layer.get("skewX"),
        &format!("{path}.skewX"),
        -89.999,
        89.999,
    )?;

    match layer.get("skewY") {
        None | Some(Value::Null) => {
            layer.remove("skewY");
        }
        Some(v) if v.as_f64() == Some(0.0) => {
            layer.remove("skewY");
        }
        Some(v) => {
            require_number(Some(v), &format!("{path}.skewY"), -89.999, 89.999)?;
        }
    }
    match layer.get("anchor").cloned() {
        None | Some(Value::Null) => {
            layer.remove("anchor");
        }
        Some(val) => {
            let arr = require_array(&val, &format!("{path}.anchor"), 2)?;
            if arr.len() != 2 {
                return Err(SchemaError::validation(
                    format!("{path}.anchor"),
                    "must be [x, y]: percent of the box",
                ));
            }
            require_number(arr.first(), &format!("{path}.anchor[0]"), -1_000.0, 1_000.0)?;
            require_number(arr.get(1), &format!("{path}.anchor[1]"), -1_000.0, 1_000.0)?;
        }
    }

    for key in ["rotateX", "rotateY", "perspective"] {
        match layer.get(key) {
            None | Some(Value::Null) => {
                layer.remove(key);
            }
            Some(v) => {
                if layer_type == LayerType::Audio {
                    return Err(SchemaError::validation(
                        format!("{path}.{key}"),
                        "needs a layer that is drawn; audio layers have no tilt",
                    ));
                }
                if key == "perspective" {
                    require_number(
                        Some(v),
                        &format!("{path}.{key}"),
                        PERSPECTIVE_MIN,
                        PERSPECTIVE_MAX,
                    )?;
                } else {
                    require_number(Some(v), &format!("{path}.{key}"), -TILT_LIMIT, TILT_LIMIT)?;
                }
            }
        }
    }

    require_number(layer.get("opacity"), &format!("{path}.opacity"), 0.0, 1.0)?;
    let fill = normalize_paint_value(
        layer.get("fill").unwrap_or(&Value::Null),
        &format!("{path}.fill"),
    )?;
    layer.insert("fill".to_string(), fill);
    require_bool(layer.get("fillEnabled"), &format!("{path}.fillEnabled"))?;
    let stroke = normalize_paint_value(
        layer.get("stroke").unwrap_or(&Value::Null),
        &format!("{path}.stroke"),
    )?;
    layer.insert("stroke".to_string(), stroke);
    require_number(
        layer.get("strokeWidth"),
        &format!("{path}.strokeWidth"),
        0.0,
        10_000.0,
    )?;
    if !matches!(
        layer.get("strokeAlign").and_then(Value::as_str),
        Some("center" | "inside" | "outside")
    ) {
        return Err(SchemaError::validation(
            format!("{path}.strokeAlign"),
            "must be center, inside, or outside",
        ));
    }
    require_number(
        layer.get("radius"),
        &format!("{path}.radius"),
        0.0,
        MAX_DIMENSION,
    )?;
    if let Some(radii_val) = layer.get("cornerRadii")
        && !radii_val.is_null()
    {
        let radii = require_array(radii_val, &format!("{path}.cornerRadii"), 4)?;
        if radii.len() != 4 {
            return Err(SchemaError::validation(
                format!("{path}.cornerRadii"),
                "must be null or contain four corner radii",
            ));
        }
        for (i, r) in radii.iter().enumerate() {
            require_number(
                Some(r),
                &format!("{path}.cornerRadii[{i}]"),
                0.0,
                MAX_DIMENSION,
            )?;
        }
    }

    require_number(layer.get("donut"), &format!("{path}.donut"), 0.0, 1.0)?;
    require_number(layer.get("sweep"), &format!("{path}.sweep"), 0.0, 1.0)?;
    require_number(
        layer.get("startAngle"),
        &format!("{path}.startAngle"),
        -360_000.0,
        360_000.0,
    )?;
    require_integer(layer.get("spikes"), &format!("{path}.spikes"), 0, 1_000)?;
    require_number(
        layer.get("starThickness"),
        &format!("{path}.starThickness"),
        0.0,
        1.0,
    )?;
    require_bool(layer.get("visible"), &format!("{path}.visible"))?;
    require_bool(layer.get("locked"), &format!("{path}.locked"))?;
    require_bool(layer.get("lockAspect"), &format!("{path}.lockAspect"))?;
    require_number(layer.get("blur"), &format!("{path}.blur"), 0.0, 1_000.0)?;

    // Backdrop styles: backgroundBlur & glass
    normalize_backdrop_style_on_layer(&mut layer, "backgroundBlur", layer_type, path)?;
    normalize_backdrop_style_on_layer(&mut layer, "glass", layer_type, path)?;

    let blend = layer
        .get("blendMode")
        .and_then(Value::as_str)
        .filter(|s| blend_mode_regex().is_match(s))
        .ok_or_else(|| {
            SchemaError::validation(
                format!("{path}.blendMode"),
                "must be a simple blend-mode name",
            )
        })?;
    let _ = blend;

    require_bool(layer.get("isMask"), &format!("{path}.isMask"))?;
    let is_mask_group = require_bool(layer.get("isMaskGroup"), &format!("{path}.isMaskGroup"))?;
    if is_mask_group && layer_type != LayerType::Group {
        return Err(SchemaError::validation(
            format!("{path}.isMaskGroup"),
            "only a group can be a mask group",
        ));
    }
    match layer.get("maskInvert") {
        None | Some(Value::Null) => {
            layer.remove("maskInvert");
        }
        Some(v) => {
            require_bool(Some(v), &format!("{path}.maskInvert"))?;
        }
    }
    match layer.get("maskMode") {
        None | Some(Value::Null) => {
            layer.remove("maskMode");
        }
        Some(v) if matches!(v.as_str(), Some("luminance" | "alpha")) => {}
        Some(_) => {
            return Err(SchemaError::validation(
                format!("{path}.maskMode"),
                "must be \"luminance\" or \"alpha\"",
            ));
        }
    }
    require_bool(layer.get("clipContent"), &format!("{path}.clipContent"))?;
    match layer.get("aboveLetterbox") {
        None | Some(Value::Null) => {
            layer.remove("aboveLetterbox");
        }
        Some(v) => {
            require_bool(Some(v), &format!("{path}.aboveLetterbox"))?;
        }
    }

    // Quality layer fields (role, perpetual, allowOverlap)
    normalize_quality_layer_fields(&mut layer, path)?;

    // Pin & recording
    match layer.get("pin").cloned() {
        None | Some(Value::Null) => {
            layer.remove("pin");
        }
        Some(pin_val) => {
            validate_pin_value(&pin_val, &format!("{path}.pin"))?;
        }
    }
    match layer.get("recording").cloned() {
        None | Some(Value::Null) => {
            layer.remove("recording");
        }
        Some(rec_val) => {
            if layer_type != LayerType::Video {
                return Err(SchemaError::validation(
                    format!("{path}.recording"),
                    "only a video layer keeps a screen recording",
                ));
            }
            validate_recording_value(&rec_val, &format!("{path}.recording"))
                .map_err(|msg| SchemaError::validation(format!("{path}.recording"), msg))?;
        }
    }

    // Playback windows
    let windows = require_array(
        layer.get("playbackWindows").unwrap_or(&Value::Null),
        &format!("{path}.playbackWindows"),
        MAX_PLAYBACK_WINDOWS,
    )?;
    for (idx, w) in windows.iter().enumerate() {
        let label = format!("{path}.playbackWindows[{idx}]");
        let wo = require_object(w, &label)?;
        let start = require_number(
            wo.get("start"),
            &format!("{label}.start"),
            0.0,
            MAX_TIME * 32.0,
        )?;
        require_number(
            wo.get("end"),
            &format!("{label}.end"),
            start,
            MAX_TIME * 32.0,
        )?;
        if !matches!(
            wo.get("visibility").and_then(Value::as_str),
            Some("during" | "before" | "after" | "both")
        ) {
            return Err(SchemaError::validation(
                format!("{label}.visibility"),
                "must be a component visibility mode",
            ));
        }
        require_bool(wo.get("hold"), &format!("{label}.hold"))?;
    }

    // Component instance fields
    if layer_type == LayerType::Component {
        require_id(
            layer.get("componentSceneId"),
            &format!("{path}.componentSceneId"),
        )?;
        require_number(
            layer.get("componentStart"),
            &format!("{path}.componentStart"),
            0.0,
            MAX_TIME,
        )?;
        require_bool(
            layer.get("componentBackgroundEnabled"),
            &format!("{path}.componentBackgroundEnabled"),
        )?;
        if !matches!(
            layer.get("componentVisibility").and_then(Value::as_str),
            Some("during" | "before" | "after" | "both")
        ) {
            return Err(SchemaError::validation(
                format!("{path}.componentVisibility"),
                "must be a component visibility mode",
            ));
        }
    } else if raw_obj.contains_key("componentBackgroundEnabled") {
        return Err(SchemaError::validation(
            format!("{path}.componentBackgroundEnabled"),
            "only a component instance can switch its source background off",
        ));
    }
    if raw_obj.contains_key("componentOverrides") && layer_type != LayerType::Component {
        return Err(SchemaError::validation(
            format!("{path}.componentOverrides"),
            "only a component instance can override layers of its main component",
        ));
    }

    // Shadow, stacked shadows, stacked strokes
    if let Some(shadow_val) = layer.get("shadow")
        && !shadow_val.is_null()
    {
        validate_shadow_value(shadow_val, &format!("{path}.shadow"))?;
    }
    match layer.get("shadows").cloned() {
        None | Some(Value::Null) => {
            layer.remove("shadows");
        }
        Some(val) => {
            if layer_type == LayerType::Audio {
                return Err(SchemaError::validation(
                    format!("{path}.shadows"),
                    "audio layers are not drawn, so they have no shadows",
                ));
            }
            let arr = require_array(&val, &format!("{path}.shadows"), MAX_STACKED_SHADOWS)?;
            if arr.is_empty() {
                layer.remove("shadows");
            } else {
                for (i, item) in arr.iter().enumerate() {
                    let at = format!("{path}.shadows[{i}]");
                    let so = require_object(item, &at)?;
                    require_color(so.get("color"), &format!("{at}.color"))?;
                    if let Some(x) = so.get("x") {
                        require_number(
                            Some(x),
                            &format!("{at}.x"),
                            -SHADOW_OFFSET_LIMIT,
                            SHADOW_OFFSET_LIMIT,
                        )?;
                    }
                    if let Some(y) = so.get("y") {
                        require_number(
                            Some(y),
                            &format!("{at}.y"),
                            -SHADOW_OFFSET_LIMIT,
                            SHADOW_OFFSET_LIMIT,
                        )?;
                    }
                    if let Some(blur) = so.get("blur") {
                        require_number(Some(blur), &format!("{at}.blur"), 0.0, SHADOW_BLUR_LIMIT)?;
                    }
                    if let Some(op) = so.get("opacity") {
                        require_number(Some(op), &format!("{at}.opacity"), 0.0, 1.0)?;
                    }
                }
            }
        }
    }
    match layer.get("strokes").cloned() {
        None | Some(Value::Null) => {
            layer.remove("strokes");
        }
        Some(val) => {
            if !matches!(
                layer_type,
                LayerType::Rectangle
                    | LayerType::Ellipse
                    | LayerType::Star
                    | LayerType::Path
                    | LayerType::Text
            ) {
                return Err(SchemaError::validation(
                    format!("{path}.strokes"),
                    "only text, rectangle, ellipse, star and path layers take a strokes list",
                ));
            }
            let arr = require_array(&val, &format!("{path}.strokes"), MAX_STACKED_STROKES)?;
            if arr.is_empty() {
                layer.remove("strokes");
            } else {
                for (i, item) in arr.iter().enumerate() {
                    let at = format!("{path}.strokes[{i}]");
                    let so = require_object(item, &at)?;
                    require_color(so.get("color"), &format!("{at}.color"))?;
                    let is_neon = so.get("style").and_then(Value::as_str) == Some("neon");
                    if let Some(w) = so.get("width") {
                        require_number(Some(w), &format!("{at}.width"), 0.0, 10_000.0)?;
                    } else if !is_neon {
                        return Err(SchemaError::validation(
                            format!("{at}.width"),
                            "must be a number from 0 to 10000",
                        ));
                    }
                }
            }
        }
    }

    // Text fields
    let text_str = require_string(
        layer.get("text"),
        &format!("{path}.text"),
        MAX_STRING_LENGTH,
    )?;
    if let Some(ranges_val) = layer.get("textStyleRanges").cloned() {
        if layer_type != LayerType::Text {
            return Err(SchemaError::validation(
                format!("{path}.textStyleRanges"),
                "only text layers can have style ranges",
            ));
        }
        normalize_text_style_ranges(&text_str, &ranges_val, &format!("{path}.textStyleRanges"))?;
    }
    require_string(layer.get("fontFamily"), &format!("{path}.fontFamily"), 256)?;
    require_font_source(layer.get("fontSource"), &format!("{path}.fontSource"))?;
    require_number(
        layer.get("fontSize"),
        &format!("{path}.fontSize"),
        0.1,
        10_000.0,
    )?;
    require_number(
        layer.get("fontWeight"),
        &format!("{path}.fontWeight"),
        1.0,
        1_000.0,
    )?;
    if !matches!(
        layer.get("fontStyle").and_then(Value::as_str),
        Some("normal" | "italic")
    ) {
        return Err(SchemaError::validation(
            format!("{path}.fontStyle"),
            "must be normal or italic",
        ));
    }
    require_number(
        layer.get("lineHeight"),
        &format!("{path}.lineHeight"),
        LINE_HEIGHT_MIN,
        LINE_HEIGHT_MAX,
    )?;
    require_number(
        layer.get("letterSpacing"),
        &format!("{path}.letterSpacing"),
        -LETTER_SPACING_LIMIT,
        LETTER_SPACING_LIMIT,
    )?;
    if !matches!(
        layer.get("textAlign").and_then(Value::as_str),
        Some("left" | "center" | "right")
    ) {
        return Err(SchemaError::validation(
            format!("{path}.textAlign"),
            "must be left, center, or right",
        ));
    }
    if !matches!(
        layer.get("verticalAlign").and_then(Value::as_str),
        Some("top" | "middle" | "bottom")
    ) {
        return Err(SchemaError::validation(
            format!("{path}.verticalAlign"),
            "must be top, middle, or bottom",
        ));
    }
    if !matches!(
        layer.get("textResize").and_then(Value::as_str),
        Some("fixed" | "height" | "width-height")
    ) {
        return Err(SchemaError::validation(
            format!("{path}.textResize"),
            "must be fixed, height, or width-height",
        ));
    }
    if !matches!(
        layer.get("textCase").and_then(Value::as_str),
        Some("normal" | "upper" | "lower")
    ) {
        return Err(SchemaError::validation(
            format!("{path}.textCase"),
            "must be normal, upper, or lower",
        ));
    }
    require_bool(layer.get("kerning"), &format!("{path}.kerning"))?;
    require_bool(layer.get("ligatures"), &format!("{path}.ligatures"))?;
    if let Some(tn) = layer.get("tabularNumbers") {
        require_bool(Some(tn), &format!("{path}.tabularNumbers"))?;
    }

    // Vector path fields
    require_string(
        layer.get("path"),
        &format!("{path}.path"),
        MAX_STRING_LENGTH,
    )?;
    if let Some(cf) = layer.get("convertedFrom")
        && (layer_type != LayerType::Path
            || !matches!(cf.as_str(), Some("rectangle" | "ellipse" | "star")))
    {
        return Err(SchemaError::validation(
            format!("{path}.convertedFrom"),
            "must identify a rectangle, ellipse, or star converted to a path",
        ));
    }
    if layer_type == LayerType::Path {
        if !matches!(
            layer.get("fillRule").and_then(Value::as_str),
            Some("nonzero" | "evenodd")
        ) {
            return Err(SchemaError::validation(
                format!("{path}.fillRule"),
                "must be nonzero or evenodd",
            ));
        }
    } else if raw_obj.contains_key("fillRule") {
        return Err(SchemaError::validation(
            format!("{path}.fillRule"),
            "only a path layer can have a fill rule",
        ));
    }

    // Media & sound fields
    let src = require_string(layer.get("src"), &format!("{path}.src"), MAX_STRING_LENGTH)?;
    if script_url_regex().is_match(&src) {
        return Err(SchemaError::validation(
            format!("{path}.src"),
            "script URLs are not allowed",
        ));
    }
    require_number(
        layer.get("mediaStart"),
        &format!("{path}.mediaStart"),
        0.0,
        MAX_TIME,
    )?;
    let media_dur = require_number(
        layer.get("mediaDuration"),
        &format!("{path}.mediaDuration"),
        0.0,
        MAX_TIME,
    )?;
    require_number(
        layer.get("mediaOffset"),
        &format!("{path}.mediaOffset"),
        0.0,
        MAX_MEDIA_SECONDS,
    )?;
    let media_src_dur = require_number(
        layer.get("mediaSourceDuration"),
        &format!("{path}.mediaSourceDuration"),
        0.0,
        MAX_MEDIA_SECONDS,
    )?;
    if !matches!(
        layer.get("mediaFreeze").and_then(Value::as_str),
        Some("none" | "first" | "last" | "both")
    ) {
        return Err(SchemaError::validation(
            format!("{path}.mediaFreeze"),
            "must be none, first, last, or both",
        ));
    }
    require_number(
        layer.get("volume"),
        &format!("{path}.volume"),
        0.0,
        MAX_VOLUME,
    )?;
    normalize_optional_cutoff(
        &mut layer,
        "lowpass",
        LOWPASS_MIN,
        LOWPASS_OPEN,
        layer_type,
        path,
    )?;
    normalize_optional_cutoff(
        &mut layer,
        "highpass",
        HIGHPASS_MIN,
        HIGHPASS_MAX,
        layer_type,
        path,
    )?;
    match layer.get("morphIn") {
        None | Some(Value::Null) => {
            layer.remove("morphIn");
        }
        Some(v) => {
            if layer_type != LayerType::Video {
                return Err(SchemaError::validation(
                    format!("{path}.morphIn"),
                    "needs a video layer",
                ));
            }
            let m = require_number(Some(v), &format!("{path}.morphIn"), 0.0, MORPH_MAX)?;
            if m > 0.0 && m < MORPH_MIN {
                return Err(SchemaError::validation(
                    format!("{path}.morphIn"),
                    format!("must be 0 (off) or from {MORPH_MIN} to {MORPH_MAX} seconds"),
                ));
            }
        }
    }
    normalize_media_timing(&mut layer, layer_type, media_dur, media_src_dur, path)?;

    // Script layer fields
    if layer_type != LayerType::Script {
        for key in ["script", "inputs", "values"] {
            if raw_obj.contains_key(key) {
                return Err(SchemaError::validation(
                    format!("{path}.{key}"),
                    format!("only a script layer has {key}; this is a {type_str} layer"),
                ));
            }
        }
    } else {
        require_string(
            layer.get("script"),
            &format!("{path}.script"),
            MAX_STRING_LENGTH,
        )?;
        require_array(
            layer.get("inputs").unwrap_or(&Value::Null),
            &format!("{path}.inputs"),
            64,
        )?;
        require_object(
            layer.get("values").unwrap_or(&Value::Null),
            &format!("{path}.values"),
        )?;
    }

    // Animations
    let raw_anims = require_array(
        layer.get("animations").unwrap_or(&Value::Null),
        &format!("{path}.animations"),
        MAX_ANIMATIONS_PER_LAYER,
    )?
    .clone();
    counters.animations += raw_anims.len();
    if counters.animations > MAX_ANIMATIONS_TOTAL {
        return Err(SchemaError::validation(
            path,
            format!("document cannot contain more than {MAX_ANIMATIONS_TOTAL} animations"),
        ));
    }
    let before_ids = counters.animation_ids.len();
    let mut anims = Vec::with_capacity(raw_anims.len());
    for (idx, anim) in raw_anims.into_iter().enumerate() {
        anims.push(normalize_animation_value(
            anim,
            &format!("{path}.animations[{idx}]"),
            &mut counters.animation_ids,
            type_str,
            0,
            0.0,
        )?);
    }
    if counters.animation_ids.len() - before_ids > MAX_ANIMATIONS_PER_LAYER {
        return Err(SchemaError::validation(
            format!("{path}.animations"),
            format!(
                "cannot contain more than {MAX_ANIMATIONS_PER_LAYER} operations including group members"
            ),
        ));
    }
    layer.insert("animations".to_string(), Value::Array(anims));

    Ok(Value::Object(layer))
}

fn normalize_backdrop_style_on_layer(
    layer: &mut Map<String, Value>,
    key: &str,
    layer_type: LayerType,
    path: &str,
) -> Result<(), SchemaError> {
    let Some(val) = layer.get(key).cloned() else {
        return Ok(());
    };
    if val.is_null() {
        layer.remove(key);
        return Ok(());
    }
    if layer_type == LayerType::Audio {
        return Err(SchemaError::validation(
            format!("{path}.{key}"),
            "audio layers cannot have backdrop styles",
        ));
    }
    let obj = require_object(&val, &format!("{path}.{key}"))?;
    if key == "backgroundBlur" {
        let mut out = serde_json::json!({ "enabled": false, "radius": 4.0, "blend": 20.0 });
        let map = out.as_object_mut().unwrap();
        for (k, v) in obj {
            match k.as_str() {
                "enabled" => {
                    map.insert(
                        k.clone(),
                        Value::Bool(require_bool(Some(v), &format!("{path}.{key}.enabled"))?),
                    );
                }
                "radius" => {
                    let n = require_number(Some(v), &format!("{path}.{key}.radius"), 0.0, 100.0)?;
                    map.insert(k.clone(), serde_json::json!(n));
                }
                "blend" => {
                    let n = require_number(Some(v), &format!("{path}.{key}.blend"), 0.0, 100.0)?;
                    map.insert(k.clone(), serde_json::json!(n));
                }
                _ => {
                    return Err(SchemaError::validation(
                        format!("{path}.{key}.{k}"),
                        "is not a Background blur field",
                    ));
                }
            }
        }
        layer.insert(key.to_string(), out);
    } else {
        let mut out = serde_json::json!({
            "enabled": false,
            "refraction": 50.0,
            "depth": 50.0,
            "dispersion": 50.0,
            "frost": 0.0,
            "lightIntensity": 100.0,
            "lightAngle": 0.0,
            "blend": 0.0,
        });
        let map = out.as_object_mut().unwrap();
        for (k, v) in obj {
            let bounds = match k.as_str() {
                "enabled" => {
                    map.insert(
                        k.clone(),
                        Value::Bool(require_bool(Some(v), &format!("{path}.{key}.enabled"))?),
                    );
                    continue;
                }
                "refraction" | "depth" | "dispersion" | "frost" | "blend" => (0.0, 100.0),
                "lightIntensity" => (0.0, 200.0),
                "lightAngle" => (-360.0, 360.0),
                _ => {
                    return Err(SchemaError::validation(
                        format!("{path}.{key}.{k}"),
                        "is not a Glass field",
                    ));
                }
            };
            let n = require_number(Some(v), &format!("{path}.{key}.{k}"), bounds.0, bounds.1)?;
            map.insert(k.clone(), serde_json::json!(n));
        }
        layer.insert(key.to_string(), out);
    }
    Ok(())
}

fn normalize_optional_cutoff(
    layer: &mut Map<String, Value>,
    key: &str,
    min: f64,
    max: f64,
    layer_type: LayerType,
    path: &str,
) -> Result<(), SchemaError> {
    match layer.get(key) {
        None | Some(Value::Null) => {
            layer.remove(key);
            Ok(())
        }
        Some(v) => {
            if !matches!(layer_type, LayerType::Video | LayerType::Audio) {
                return Err(SchemaError::validation(
                    format!("{path}.{key}"),
                    "needs a video or audio layer",
                ));
            }
            let n = require_number(Some(v), &format!("{path}.{key}"), 0.0, max)?;
            if n > 0.0 && n < min {
                return Err(SchemaError::validation(
                    format!("{path}.{key}"),
                    format!("must be 0 (off) or from {min} to {max} Hz"),
                ));
            }
            Ok(())
        }
    }
}

fn normalize_media_timing(
    layer: &mut Map<String, Value>,
    layer_type: LayerType,
    media_dur: f64,
    media_src_dur: f64,
    path: &str,
) -> Result<(), SchemaError> {
    let timing_rules: [(&str, &[LayerType]); 6] = [
        (
            "mediaSpeed",
            &[LayerType::Video, LayerType::Audio, LayerType::Image],
        ),
        (
            "mediaReverse",
            &[LayerType::Video, LayerType::Audio, LayerType::Image],
        ),
        ("mediaFrameRate", &[LayerType::Video, LayerType::Image]),
        ("mediaInterpolation", &[LayerType::Video]),
        ("mediaPitch", &[LayerType::Video, LayerType::Audio]),
        ("mediaMotionBlur", &[LayerType::Video]),
    ];
    for (key, allowed) in timing_rules {
        match layer.get(key) {
            None => {}
            Some(Value::Null) => {
                layer.remove(key);
            }
            Some(_) if !allowed.contains(&layer_type) => {
                return Err(SchemaError::validation(
                    format!("{path}.{key}"),
                    format!("not supported on a {} layer", layer_type.as_str()),
                ));
            }
            Some(_) => {}
        }
    }
    if let Some(v) = layer.get("mediaSpeed") {
        require_number(
            Some(v),
            &format!("{path}.mediaSpeed"),
            MIN_MEDIA_SPEED,
            MAX_MEDIA_SPEED,
        )?;
    }
    if let Some(v) = layer.get("mediaFrameRate") {
        require_number(
            Some(v),
            &format!("{path}.mediaFrameRate"),
            MIN_MEDIA_FRAME_RATE,
            MAX_MEDIA_FRAME_RATE,
        )?;
    }
    match layer.get("frameRate") {
        None | Some(Value::Null) => {
            layer.remove("frameRate");
        }
        Some(v) => {
            if layer_type == LayerType::Audio {
                return Err(SchemaError::validation(
                    format!("{path}.frameRate"),
                    "needs a layer that is drawn; a sound has no pictures",
                ));
            }
            require_number(Some(v), &format!("{path}.frameRate"), 1.0, 120.0)?;
        }
    }
    if let Some(v) = layer.get("mediaInterpolation")
        && !matches!(v.as_str(), Some("nearest" | "blend" | "flow"))
    {
        return Err(SchemaError::validation(
            format!("{path}.mediaInterpolation"),
            "must be nearest, blend, flow",
        ));
    }
    if let Some(v) = layer.get("mediaPitch")
        && !matches!(v.as_str(), Some("keep" | "follow"))
    {
        return Err(SchemaError::validation(
            format!("{path}.mediaPitch"),
            "must be keep or follow",
        ));
    }
    if let Some(v) = layer.get("mediaMotionBlur") {
        require_number(
            Some(v),
            &format!("{path}.mediaMotionBlur"),
            0.0,
            MAX_SHUTTER_ANGLE,
        )?;
    }
    if let Some(v) = layer.get("mediaReverse") {
        let rev = require_bool(Some(v), &format!("{path}.mediaReverse"))?;
        if rev
            && (media_dur.is_nan() || media_dur <= 0.0)
            && !(layer_type != LayerType::Image && media_src_dur > 0.0)
        {
            return Err(SchemaError::validation(
                format!("{path}.mediaReverse"),
                "needs a known end: set mediaDuration or mediaSourceDuration",
            ));
        }
    }
    match layer.get("log") {
        None | Some(Value::Null) => {
            layer.remove("log");
        }
        Some(v) => {
            if layer_type != LayerType::Video {
                return Err(SchemaError::validation(
                    format!("{path}.log"),
                    "needs a video layer",
                ));
            }
            if v.as_str() != Some("apple-log") {
                return Err(SchemaError::validation(
                    format!("{path}.log"),
                    "must be \"apple-log\", or null for none",
                ));
            }
        }
    }
    match layer.get("uiZoom") {
        None | Some(Value::Null) => {
            layer.remove("uiZoom");
        }
        Some(v) if v.as_f64() == Some(1.0) => {
            layer.remove("uiZoom");
        }
        Some(v) => {
            if layer_type != LayerType::Video {
                return Err(SchemaError::validation(
                    format!("{path}.uiZoom"),
                    "needs a video layer",
                ));
            }
            require_number(Some(v), &format!("{path}.uiZoom"), 1.0, 4.0)?;
        }
    }
    Ok(())
}

fn validate_shadow_value(value: &Value, path: &str) -> Result<(), SchemaError> {
    let obj = require_object(value, path)?;
    require_color(obj.get("color"), &format!("{path}.color"))?;
    require_number(
        obj.get("x"),
        &format!("{path}.x"),
        -SHADOW_OFFSET_LIMIT,
        SHADOW_OFFSET_LIMIT,
    )?;
    require_number(
        obj.get("y"),
        &format!("{path}.y"),
        -SHADOW_OFFSET_LIMIT,
        SHADOW_OFFSET_LIMIT,
    )?;
    require_number(
        obj.get("blur"),
        &format!("{path}.blur"),
        0.0,
        SHADOW_BLUR_LIMIT,
    )?;
    Ok(())
}

fn normalize_text_style_ranges(text: &str, value: &Value, path: &str) -> Result<(), SchemaError> {
    let arr = require_array(value, path, MAX_TEXT_STYLE_RANGES)?;
    let utf16_len = text.encode_utf16().count() as i64;
    let mut prev_start = -1i64;
    let mut prev_end = -1i64;
    for (idx, item) in arr.iter().enumerate() {
        let item_path = format!("{path}[{idx}]");
        let obj = require_object(item, &item_path)?;
        let start = require_integer(
            obj.get("start"),
            &format!("{item_path}.start"),
            0,
            utf16_len,
        )?;
        let end = require_integer(obj.get("end"), &format!("{item_path}.end"), 0, utf16_len)?;
        if end < start {
            return Err(SchemaError::validation(
                &item_path,
                "end must be greater than or equal to start",
            ));
        }
        if start < prev_start {
            return Err(SchemaError::validation(
                path,
                "ranges must be sorted by start offset",
            ));
        }
        if start < prev_end {
            return Err(SchemaError::validation(path, "ranges cannot overlap"));
        }
        let style = require_object(
            obj.get("style").unwrap_or(&Value::Null),
            &format!("{item_path}.style"),
        )?;
        if let Some(fill) = style.get("fill") {
            normalize_paint_value(fill, &format!("{item_path}.style.fill"))?;
        }
        if let Some(fs) = style.get("fontSource") {
            require_font_source(Some(fs), &format!("{item_path}.style.fontSource"))?;
        }
        prev_start = start;
        prev_end = end;
    }
    Ok(())
}

fn validate_pin_value(value: &Value, path: &str) -> Result<(), SchemaError> {
    let obj = require_object(value, path)?;
    let track = require_string(obj.get("track"), &format!("{path}.track"), 128)?;
    if track.is_empty() {
        return Err(SchemaError::validation(
            format!("{path}.track"),
            "must be the track's name",
        ));
    }
    if let Some(offset) = obj.get("offset") {
        let arr = require_array(offset, &format!("{path}.offset"), 2)?;
        if arr.len() != 2 || !arr.iter().all(|v| v.as_f64().is_some_and(f64::is_finite)) {
            return Err(SchemaError::validation(
                format!("{path}.offset"),
                "must be [dx, dy] in scene pixels",
            ));
        }
    }
    validate_track_samples(obj.get("path"), &format!("{path}.path"))?;
    validate_surface(obj.get("surface"), obj.get("path"), path)?;
    Ok(())
}

fn validate_track_samples(value: Option<&Value>, path: &str) -> Result<(), SchemaError> {
    let samples = require_array(value.unwrap_or(&Value::Null), path, MAX_PIN_SAMPLES)?;
    if samples.is_empty() {
        return Err(SchemaError::validation(
            path,
            format!("must be a list of 1 to {MAX_PIN_SAMPLES} samples"),
        ));
    }
    for (idx, sample) in samples.iter().enumerate() {
        let ok = sample.as_array().is_some_and(|arr| {
            arr.len() == 6 && arr.iter().all(|v| v.as_f64().is_some_and(f64::is_finite))
        });
        if !ok {
            return Err(SchemaError::validation(
                format!("{path}[{idx}]"),
                "must be [t, cx, cy, w, h, confidence]",
            ));
        }
    }
    Ok(())
}

/// A followed surface has one row of eight numbers a sample.
fn validate_surface(
    rows: Option<&Value>,
    samples: Option<&Value>,
    path: &str,
) -> Result<(), SchemaError> {
    let Some(rows) = rows.filter(|v| !v.is_null()) else {
        return Ok(());
    };
    let path = format!("{path}.surface");
    let rows = require_array(rows, &path, MAX_PIN_SAMPLES)?;
    let same = samples.and_then(Value::as_array).map(Vec::len) == Some(rows.len());
    let whole = rows.iter().all(|row| {
        row.as_array().is_some_and(|r| {
            r.len() == 8 && r.iter().all(|v| v.as_f64().is_some_and(f64::is_finite))
        })
    });
    if same && whole {
        return Ok(());
    }
    Err(SchemaError::validation(
        path,
        "must be one row of eight numbers a sample",
    ))
}

fn normalize_scene_tracks(scene: &mut Map<String, Value>, path: &str) -> Result<(), SchemaError> {
    match scene.get("tracks") {
        None | Some(Value::Null) => {
            scene.remove("tracks");
            return Ok(());
        }
        _ => {}
    }
    let tracks = require_array(
        scene.get("tracks").unwrap(),
        &format!("{path}.tracks"),
        MAX_TRACKS,
    )?;
    let mut names = HashSet::new();
    for (idx, track) in tracks.iter().enumerate() {
        let label = format!("{path}.tracks[{idx}]");
        let obj = require_object(track, &label)?;
        let name = obj
            .get("name")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| {
                SchemaError::validation(&label, "must be {name, layerId, src, at, samples}")
            })?;
        if !names.insert(name.to_string()) {
            return Err(SchemaError::validation(
                format!("{label}.name"),
                format!("two tracks are named \"{name}\""),
            ));
        }
        validate_track_samples(obj.get("samples"), &format!("{label}.samples"))?;
        validate_surface(obj.get("surface"), obj.get("samples"), &label)?;
    }
    Ok(())
}

/// Checks `document.codePieces`: named pieces of code that programs share.
fn normalize_code_pieces(doc: &mut Map<String, Value>) -> Result<(), SchemaError> {
    let path = "document.codePieces";
    let Some(given) = doc.remove("codePieces").filter(|v| !v.is_null()) else {
        return Ok(());
    };
    let Value::Object(pieces) = given else {
        return Err(SchemaError::validation(path, "must be an object of texts"));
    };
    if pieces.len() > crate::limits::MAX_CODE_PIECES {
        return Err(SchemaError::validation(
            path,
            format!(
                "a project keeps at most {} pieces of code; remove one with code: null",
                crate::limits::MAX_CODE_PIECES
            ),
        ));
    }
    for (name, code) in &pieces {
        let path = format!("{path}.{name}");
        if !crate::data_lists::is_list_name(name) {
            return Err(SchemaError::validation(
                path,
                "a piece is named with 1 to 32 letters, digits or _, starting with a letter",
            ));
        }
        require_string(Some(code), &path, crate::limits::MAX_PIECE_CODE)?;
    }
    if !pieces.is_empty() {
        doc.insert("codePieces".to_string(), Value::Object(pieces));
    }
    Ok(())
}

/// A `program` effect carries its GPU code and the layers it reads; no other effect does.
fn normalize_program(
    anim: &mut Map<String, Value>,
    is_program: bool,
    path: &str,
) -> Result<(), SchemaError> {
    if !is_program {
        for field in ["code", "inputs", "data", "models"] {
            if anim.get(field).is_some_and(|v| !v.is_null()) {
                return Err(SchemaError::validation(
                    format!("{path}.{field}"),
                    "is only for effect \"program\"",
                ));
            }
            anim.remove(field);
        }
        return Ok(());
    }
    let code = require_string(
        anim.get("code"),
        &format!("{path}.code"),
        crate::limits::MAX_PROGRAM_CODE,
    )?;
    if code.trim().is_empty() {
        return Err(SchemaError::validation(
            format!("{path}.code"),
            "must hold the program",
        ));
    }
    match anim.get("data") {
        None | Some(Value::Null) => {
            anim.remove("data");
        }
        Some(Value::Object(lists)) => {
            for (name, list) in lists {
                require_string(Some(list), &format!("{path}.data.{name}"), 128)?;
            }
        }
        Some(_) => {
            return Err(SchemaError::validation(
                format!("{path}.data"),
                "must be an object of names and lists",
            ));
        }
    }
    match anim.get("models") {
        None | Some(Value::Null) => {
            anim.remove("models");
        }
        Some(Value::Object(models)) if models.len() <= crate::limits::MAX_PROGRAM_MODELS => {
            for (name, file) in models {
                require_string(Some(file), &format!("{path}.models.{name}"), 512)?;
            }
        }
        Some(_) => {
            return Err(SchemaError::validation(
                format!("{path}.models"),
                format!(
                    "must be an object of names and 3D model files, at most {}",
                    crate::limits::MAX_PROGRAM_MODELS
                ),
            ));
        }
    }
    match anim.get("inputs") {
        None | Some(Value::Null) => {
            anim.remove("inputs");
        }
        Some(Value::Object(inputs)) => {
            // A transition's shots are not `//! input` lines; each shot may be several layers.
            let shot = |name: &str| name.starts_with("from_shot") || name.starts_with("to_shot");
            let shots = inputs.keys().filter(|name| shot(name)).count();
            if shots > crate::limits::MAX_PROGRAM_SHOT_LAYERS {
                return Err(SchemaError::validation(
                    format!("{path}.inputs"),
                    format!(
                        "the two shots of a transition hold at most {} layers; group some of them",
                        crate::limits::MAX_PROGRAM_SHOT_LAYERS
                    ),
                ));
            }
            if inputs.len() - shots > crate::limits::MAX_PROGRAM_INPUTS {
                return Err(SchemaError::validation(
                    format!("{path}.inputs"),
                    format!(
                        "a program reads at most {} other layers",
                        crate::limits::MAX_PROGRAM_INPUTS
                    ),
                ));
            }
            for (name, layer) in inputs {
                require_string(Some(layer), &format!("{path}.inputs.{name}"), 128)?;
            }
        }
        Some(_) => {
            return Err(SchemaError::validation(
                format!("{path}.inputs"),
                "must be an object of input names and layers",
            ));
        }
    }
    Ok(())
}

fn normalize_animation_value(
    mut raw: Value,
    path: &str,
    ids: &mut HashSet<String>,
    layer_type: &str,
    depth: usize,
    offset: f64,
) -> Result<Value, SchemaError> {
    let anim = raw
        .as_object_mut()
        .ok_or_else(|| SchemaError::validation(path, "must be an object"))?;

    let id = require_id(anim.get("id"), &format!("{path}.id"))?;
    if !ids.insert(id.clone()) {
        return Err(SchemaError::validation(
            format!("{path}.id"),
            format!("duplicate animation ID \"{id}\""),
        ));
    }
    if ids.len() > MAX_ANIMATIONS_TOTAL {
        return Err(SchemaError::validation(
            path,
            format!("document cannot contain more than {MAX_ANIMATIONS_TOTAL} animations"),
        ));
    }
    anim.insert("id".to_string(), Value::String(id));

    let name = require_string(anim.get("name"), &format!("{path}.name"), 256)?;
    anim.insert("name".to_string(), Value::String(name));

    match anim.get("enabled") {
        None => {}
        Some(v) if v.as_bool() == Some(true) => {
            anim.remove("enabled");
        }
        Some(v) if v.as_bool() == Some(false) => {}
        Some(_) => {
            return Err(SchemaError::validation(
                format!("{path}.enabled"),
                "must be true or false",
            ));
        }
    }

    match anim.get("fromCurrent") {
        None | Some(Value::Null) => {
            anim.remove("fromCurrent");
        }
        Some(v) if v.as_bool() == Some(false) => {
            anim.remove("fromCurrent");
        }
        Some(v) if v.as_bool() == Some(true) => {
            if anim.get("kind").and_then(Value::as_str) != Some("custom")
                || anim.contains_key("preset")
            {
                return Err(SchemaError::validation(
                    format!("{path}.fromCurrent"),
                    "requires a custom operation without preset metadata",
                ));
            }
        }
        Some(_) => {
            return Err(SchemaError::validation(
                format!("{path}.fromCurrent"),
                "must be true or false",
            ));
        }
    }

    let kind = anim
        .get("kind")
        .and_then(Value::as_str)
        .ok_or_else(|| {
            SchemaError::validation(
                format!("{path}.kind"),
                "must be in, out, custom, hide, show, change-text, counter, composed, or effect",
            )
        })?
        .to_string();

    if kind == "composed" {
        if depth >= MAX_ANIMATION_GROUP_DEPTH {
            return Err(SchemaError::validation(
                path,
                format!("animation groups cannot exceed {MAX_ANIMATION_GROUP_DEPTH} levels"),
            ));
        }
        let start = require_number(anim.get("start"), &format!("{path}.start"), 0.0, MAX_TIME)?;
        let allowed_composed = ["id", "name", "kind", "start", "enabled", "animations"];
        for key in anim.keys() {
            if !allowed_composed.contains(&key.as_str()) {
                return Err(SchemaError::validation(
                    format!("{path}.{key}"),
                    "is not a Composed group field",
                ));
            }
        }
        let children = match anim.remove("animations") {
            Some(Value::Array(arr)) => {
                if arr.is_empty() {
                    return Err(SchemaError::validation(
                        format!("{path}.animations"),
                        "a Composed group needs at least one member",
                    ));
                }
                if arr.len() > MAX_ANIMATIONS_PER_LAYER {
                    return Err(SchemaError::validation(
                        format!("{path}.animations"),
                        format!("cannot contain more than {MAX_ANIMATIONS_PER_LAYER} items"),
                    ));
                }
                arr
            }
            _ => {
                return Err(SchemaError::validation(
                    format!("{path}.animations"),
                    "must be an array",
                ));
            }
        };
        let mut normalized_children = Vec::with_capacity(children.len());
        for (idx, child) in children.into_iter().enumerate() {
            normalized_children.push(normalize_animation_value(
                child,
                &format!("{path}.animations[{idx}]"),
                ids,
                layer_type,
                depth + 1,
                offset + start,
            )?);
        }
        anim.insert("animations".to_string(), Value::Array(normalized_children));
        return Ok(raw);
    }

    if anim.contains_key("animations") {
        return Err(SchemaError::validation(
            format!("{path}.animations"),
            "members require a Composed group",
        ));
    }

    let start = require_number(anim.get("start"), &format!("{path}.start"), 0.0, MAX_TIME)?;
    let dur_opt = anim.get("duration").and_then(Value::as_f64);
    if offset + start + dur_opt.unwrap_or(0.0) > MAX_TIME {
        return Err(SchemaError::validation(
            path,
            format!("absolute start plus duration cannot exceed {MAX_TIME} seconds"),
        ));
    }

    match kind.as_str() {
        "hide" | "show" => {
            let forbidden = [
                "duration",
                "easing",
                "intensity",
                "from",
                "to",
                "unit",
                "stagger",
                "delays",
                "scatter",
                "range",
                "order",
                "orderSeed",
                "smoothing",
                "smoothingIntensity",
                "textAnchor",
                "textClip",
                "anchor",
                "motionPath",
                "shadowChannels",
                "behavior",
                "keys",
                "fill",
                "peak",
                "return",
            ];
            for field in forbidden {
                if anim.contains_key(field) {
                    return Err(SchemaError::validation(
                        format!("{path}.{field}"),
                        format!("a {kind} operation is instant and cannot have {field}"),
                    ));
                }
            }
            Ok(raw)
        }
        "change-text" => {
            if layer_type != "text" {
                return Err(SchemaError::validation(
                    path,
                    "a Change text operation needs a text layer",
                ));
            }
            require_string(anim.get("text"), &format!("{path}.text"), MAX_STRING_LENGTH)?;
            let overlap = if !anim.contains_key("overlap") {
                anim.insert("overlap".to_string(), Value::Bool(false));
                false
            } else {
                require_bool(anim.get("overlap"), &format!("{path}.overlap"))?
            };
            let out_effect = normalize_text_effect(anim.get("out"), &format!("{path}.out"), "out")?;
            let in_effect = normalize_text_effect(anim.get("in"), &format!("{path}.in"), "in")?;
            let out_dur = out_effect
                .get("duration")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let in_dur = in_effect
                .get("duration")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            let effect_seconds = if overlap {
                out_dur.max(in_dur)
            } else {
                out_dur + in_dur
            };
            if start + effect_seconds > MAX_TIME || offset + start + effect_seconds > MAX_TIME {
                return Err(SchemaError::validation(
                    path,
                    format!(
                        "start plus the out and in effect durations cannot exceed {MAX_TIME} seconds"
                    ),
                ));
            }
            anim.insert("out".to_string(), out_effect);
            anim.insert("in".to_string(), in_effect);
            Ok(raw)
        }
        "counter" => {
            if layer_type != "text" {
                return Err(SchemaError::validation(
                    path,
                    "a Counter needs a text layer",
                ));
            }
            let duration = require_number(
                anim.get("duration"),
                &format!("{path}.duration"),
                0.001,
                MAX_TIME,
            )?;
            if start + duration > MAX_TIME {
                return Err(SchemaError::validation(
                    path,
                    format!("start plus duration cannot exceed {MAX_TIME} seconds"),
                ));
            }
            normalize_easing_field(anim, path)?;
            normalize_intensity_field(anim, path)?;
            if !anim.contains_key("step") {
                anim.insert("step".to_string(), serde_json::json!(1.0));
            }
            for f in ["from", "to", "step"] {
                if !anim
                    .get(f)
                    .and_then(Value::as_f64)
                    .is_some_and(f64::is_finite)
                {
                    return Err(SchemaError::validation(
                        format!("{path}.{f}"),
                        "must be a number",
                    ));
                }
            }
            let out_effect = normalize_text_effect(anim.get("out"), &format!("{path}.out"), "out")?;
            let in_effect = normalize_text_effect(anim.get("in"), &format!("{path}.in"), "in")?;
            anim.insert("out".to_string(), out_effect);
            anim.insert("in".to_string(), in_effect);
            Ok(raw)
        }
        "effect" => {
            if layer_type == "audio" {
                return Err(SchemaError::validation(
                    path,
                    "Effects need a layer that is drawn",
                ));
            }
            let effect_key = require_string(anim.get("effect"), &format!("{path}.effect"), 128)?;
            if effect_key.is_empty() {
                return Err(SchemaError::validation(
                    format!("{path}.effect"),
                    "must name an effect",
                ));
            }
            let duration = require_number(
                anim.get("duration"),
                &format!("{path}.duration"),
                0.001,
                MAX_TIME,
            )?;
            if start + duration > MAX_TIME {
                return Err(SchemaError::validation(
                    path,
                    format!("start plus duration cannot exceed {MAX_TIME} seconds"),
                ));
            }
            normalize_program(anim, effect_key == "program", path)?;
            let spec = effect_catalog().get(effect_key.as_str());
            let default_easing = spec.map_or("linear", |s| s.easing.as_str());
            if !anim.contains_key("easing") || anim.get("easing").is_some_and(Value::is_null) {
                anim.insert(
                    "easing".to_string(),
                    Value::String(default_easing.to_string()),
                );
            }
            normalize_easing_field(anim, path)?;
            match anim.get("intensity") {
                None | Some(Value::Null) => {
                    anim.remove("intensity");
                }
                Some(_) => {
                    normalize_intensity_field(anim, path)?;
                }
            }
            // Merge catalog default parameters into `to` (matching normalizeEffectParameters).
            let raw_to = anim
                .get("to")
                .and_then(Value::as_object)
                .cloned()
                .ok_or_else(|| {
                    SchemaError::validation(format!("{path}.to"), "must be an object")
                })?;
            let mut normalized_to = spec.map(|s| s.defaults.clone()).unwrap_or_default();
            for (k, v) in raw_to {
                normalized_to.insert(k, v);
            }
            anim.insert("to".to_string(), Value::Object(normalized_to));

            match anim.get("from") {
                None | Some(Value::Null) => {
                    anim.remove("from");
                }
                Some(Value::Object(m)) if m.is_empty() => {
                    anim.remove("from");
                }
                Some(Value::Object(_)) => {}
                Some(_) => {
                    return Err(SchemaError::validation(
                        format!("{path}.from"),
                        "must be an object",
                    ));
                }
            }

            if let Some(hold_val) = anim.get("hold") {
                let hold = require_bool(Some(hold_val), &format!("{path}.hold"))?;
                if !hold && spec.is_some_and(|s| s.kind == "ranged") {
                    return Err(SchemaError::validation(
                        format!("{path}.hold"),
                        format!(
                            "hold is for value effects; {effect_key} draws only inside its window unless keepStill holds it"
                        ),
                    ));
                }
                // For a program it means something: it runs on after its duration.
                if hold && !anim.contains_key("code") {
                    anim.remove("hold");
                }
            }

            if let Some(s) = spec {
                if s.kind == "ranged" {
                    let ks = anim
                        .get("keepStill")
                        .and_then(Value::as_str)
                        .map(String::from)
                        .or_else(|| s.keep_still.clone())
                        .unwrap_or_else(|| "both".to_string());
                    if !matches!(ks.as_str(), "off" | "start" | "end" | "both") {
                        return Err(SchemaError::validation(
                            format!("{path}.keepStill"),
                            "must be off, start, end, or both",
                        ));
                    }
                    anim.insert("keepStill".to_string(), Value::String(ks));
                } else if anim.contains_key("keepStill") {
                    return Err(SchemaError::validation(
                        format!("{path}.keepStill"),
                        "keepStill is only available on ranged effects",
                    ));
                }
            } else if let Some(ks) = anim.get("keepStill")
                && !matches!(ks.as_str(), Some("off" | "start" | "end" | "both"))
            {
                return Err(SchemaError::validation(
                    format!("{path}.keepStill"),
                    "must be off, start, end, or both",
                ));
            }
            Ok(raw)
        }
        "in" | "out" | "custom" => {
            if anim.contains_key("effect") || anim.contains_key("keepStill") {
                return Err(SchemaError::validation(
                    path,
                    "effect and keepStill fields require kind effect",
                ));
            }
            let duration = require_number(
                anim.get("duration"),
                &format!("{path}.duration"),
                0.001,
                MAX_TIME,
            )?;
            if start + duration > MAX_TIME {
                return Err(SchemaError::validation(
                    path,
                    format!("start plus duration cannot exceed {MAX_TIME} seconds"),
                ));
            }
            normalize_easing_field(anim, path)?;
            normalize_intensity_field(anim, path)?;

            if let Some(keys_val) = anim.get("keys").cloned() {
                if keys_val.is_null() {
                    anim.remove("keys");
                } else {
                    if kind != "custom" {
                        return Err(SchemaError::validation(
                            format!("{path}.keys"),
                            "only a custom animation has keys",
                        ));
                    }
                    let keys_arr =
                        require_array(&keys_val, &format!("{path}.keys"), MAX_ANIMATION_KEYS)?;
                    if keys_arr.len() < 3 {
                        return Err(SchemaError::validation(
                            format!("{path}.keys"),
                            "needs 3 or more keys (two ends are from and to)",
                        ));
                    }
                    let mut prev_t = -1.0_f64;
                    let mut normalized_keys = Vec::with_capacity(keys_arr.len());
                    for (kidx, kv) in keys_arr.iter().enumerate() {
                        let at = format!("{path}.keys[{kidx}]");
                        let ko = require_object(kv, &at)?;
                        let t = require_number(ko.get("t"), &format!("{at}.t"), 0.0, 1.0)?;
                        if t <= prev_t {
                            return Err(SchemaError::validation(
                                format!("{at}.t"),
                                "must be later than the key before it",
                            ));
                        }
                        prev_t = t;
                        let val_obj = require_object(
                            ko.get("value").unwrap_or(&Value::Null),
                            &format!("{at}.value"),
                        )?;
                        if val_obj.is_empty() {
                            return Err(SchemaError::validation(
                                format!("{at}.value"),
                                "must name at least one property",
                            ));
                        }
                        let mut kout = ko.clone();
                        if let Some(ease) = ko.get("ease") {
                            if !ease.is_null() {
                                let normalized_ease =
                                    EasingSpec::from_value(ease).map_err(|m| {
                                        SchemaError::validation(format!("{at}.ease"), m)
                                    })?;
                                kout.insert("ease".to_string(), normalized_ease.to_value());
                            } else {
                                kout.remove("ease");
                            }
                        }
                        normalized_keys.push(Value::Object(kout));
                    }
                    if let Some(first_val) = normalized_keys
                        .first()
                        .and_then(|k| k.get("value"))
                        .cloned()
                    {
                        anim.insert("from".to_string(), first_val);
                    }
                    if let Some(last_val) =
                        normalized_keys.last().and_then(|k| k.get("value")).cloned()
                    {
                        anim.insert("to".to_string(), last_val);
                    }
                    anim.insert("keys".to_string(), Value::Array(normalized_keys));
                }
            }

            let from_obj = require_object(
                anim.get("from").unwrap_or(&Value::Null),
                &format!("{path}.from"),
            )?
            .clone();
            let to_obj = require_object(
                anim.get("to").unwrap_or(&Value::Null),
                &format!("{path}.to"),
            )?
            .clone();
            if from_obj.is_empty() && to_obj.is_empty() && !anim.contains_key("behavior") {
                return Err(SchemaError::validation(
                    path,
                    "must animate at least one property",
                ));
            }
            if !anim.contains_key("unit") {
                anim.insert("unit".to_string(), Value::String("layer".to_string()));
            }
            if !anim.contains_key("stagger") {
                anim.insert("stagger".to_string(), serde_json::json!(0.0));
            } else {
                require_number(anim.get("stagger"), &format!("{path}.stagger"), 0.0, 60.0)?;
            }
            if !anim.contains_key("order") {
                anim.insert("order".to_string(), Value::String("forward".to_string()));
            }
            if let Some(fill_val) = anim.get("fill") {
                if fill_val.is_null() {
                    anim.remove("fill");
                } else if !matches!(fill_val.as_str(), Some("both" | "forwards")) {
                    return Err(SchemaError::validation(
                        format!("{path}.fill"),
                        "must be \"both\" or \"forwards\"",
                    ));
                }
            }
            Ok(raw)
        }
        _ => Err(SchemaError::validation(
            format!("{path}.kind"),
            "must be in, out, custom, hide, show, change-text, counter, composed, or effect",
        )),
    }
}

fn normalize_easing_field(anim: &mut Map<String, Value>, path: &str) -> Result<(), SchemaError> {
    let easing_val = anim.get("easing").ok_or_else(|| {
        SchemaError::validation(
            format!("{path}.easing"),
            "easing must be a name or four-number cubic bezier",
        )
    })?;
    let canonical = EasingSpec::from_value(easing_val)
        .map_err(|msg| SchemaError::validation(format!("{path}.easing"), msg))?;
    anim.insert("easing".to_string(), canonical.to_value());
    Ok(())
}

fn normalize_intensity_field(anim: &mut Map<String, Value>, path: &str) -> Result<(), SchemaError> {
    if let Some(val) = anim.get("intensity") {
        require_integer(Some(val), &format!("{path}.intensity"), 0, 100)?;
    }
    Ok(())
}

fn validate_components(scenes: &mut [Value]) -> Result<(), SchemaError> {
    let scene_ids: HashSet<String> = scenes
        .iter()
        .filter_map(|s| s.get("id").and_then(Value::as_str).map(String::from))
        .collect();

    // Clean invalid or duplicate bulkVariant references.
    let mut bulk_keys = HashSet::new();
    for scene in scenes.iter_mut() {
        let sid = scene
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let remove = if let Some(bv) = scene.get("bulkVariant").and_then(Value::as_object) {
            let base = bv.get("baseSceneId").and_then(Value::as_str).unwrap_or("");
            let key = bv.get("key").and_then(Value::as_str).unwrap_or("");
            base == sid
                || !scene_ids.contains(base)
                || !bulk_keys.insert((base.to_string(), key.to_string()))
        } else {
            false
        };
        if remove && let Some(obj) = scene.as_object_mut() {
            obj.remove("bulkVariant");
        }
    }

    // Build lookup of scene metadata for cycle/depth/size checks.
    type SceneInfoEntry = (bool, f64, f64, Vec<(String, Option<String>)>);
    type SceneInfoMap = HashMap<String, SceneInfoEntry>;
    let mut scene_info: SceneInfoMap = HashMap::with_capacity(scenes.len());
    let mut scene_layer_types: HashMap<String, HashMap<String, String>> = HashMap::new();
    for scene in scenes.iter() {
        let sid = scene
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let is_comp = scene
            .get("isComponent")
            .and_then(Value::as_bool)
            .unwrap_or(false);
        let w = scene.get("width").and_then(Value::as_f64).unwrap_or(640.0);
        let h = scene.get("height").and_then(Value::as_f64).unwrap_or(360.0);
        let mut comp_refs = Vec::new();
        let mut ltypes = HashMap::new();
        if let Some(layers) = scene.get("layers").and_then(Value::as_array) {
            for layer in layers {
                let lid = layer
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let ltype = layer
                    .get("type")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                ltypes.insert(lid.clone(), ltype.clone());
                if ltype == "component" {
                    let target = layer
                        .get("componentSceneId")
                        .and_then(Value::as_str)
                        .map(String::from);
                    comp_refs.push((lid, target));
                }
            }
        }
        scene_info.insert(sid.clone(), (is_comp, w, h, comp_refs));
        scene_layer_types.insert(sid, ltypes);
    }

    // Check cycles, depth <= 16, expanded layer count <= MAX_LAYERS_TOTAL.
    let mut counts: HashMap<String, (usize, usize)> = HashMap::new();
    fn visit(
        sid: &str,
        chain: &mut Vec<String>,
        scene_info: &SceneInfoMap,
        counts: &mut HashMap<String, (usize, usize)>,
    ) -> Result<(usize, usize), SchemaError> {
        if chain.iter().any(|c| c == sid) {
            return Err(SchemaError::validation(
                format!("scene.{sid}"),
                "component references contain a cycle",
            ));
        }
        if chain.len() > MAX_COMPONENT_DEPTH {
            return Err(SchemaError::validation(
                format!("scene.{sid}"),
                "components are nested too deeply",
            ));
        }
        if let Some(&cached) = counts.get(sid) {
            if chain.len() + cached.1 > MAX_COMPONENT_DEPTH {
                return Err(SchemaError::validation(
                    format!("scene.{sid}"),
                    "components are nested too deeply",
                ));
            }
            return Ok(cached);
        }
        let Some((_, _, _, refs)) = scene_info.get(sid) else {
            return Ok((0, 0));
        };
        let mut count = refs.len();
        let mut depth = 0usize;
        chain.push(sid.to_string());
        for (layer_id, target_opt) in refs {
            let target_id = target_opt.as_deref().unwrap_or("");
            let Some(&(is_comp, _, _, _)) = scene_info.get(target_id) else {
                return Err(SchemaError::validation(
                    format!("layer.{layer_id}.componentSceneId"),
                    "must reference a main component scene",
                ));
            };
            if !is_comp {
                return Err(SchemaError::validation(
                    format!("layer.{layer_id}.componentSceneId"),
                    "must reference a main component scene",
                ));
            }
            let (child_count, child_depth) = visit(target_id, chain, scene_info, counts)?;
            count += 1 + child_count;
            depth = depth.max(child_depth + 1);
            if count > MAX_LAYERS_TOTAL {
                return Err(SchemaError::validation(
                    format!("scene.{sid}"),
                    "expanded components contain too many layers",
                ));
            }
        }
        chain.pop();
        if chain.len() + depth > MAX_COMPONENT_DEPTH {
            return Err(SchemaError::validation(
                format!("scene.{sid}"),
                "components are nested too deeply",
            ));
        }
        counts.insert(sid.to_string(), (count, depth));
        Ok((count, depth))
    }

    let all_ids: Vec<String> = scene_info.keys().cloned().collect();
    for sid in &all_ids {
        visit(sid, &mut Vec::new(), &scene_info, &mut counts)?;
    }

    // Sync component instance dimensions and normalize componentOverrides / legacyStyleOverrides.
    let mut total_override_entries = 0usize;
    for (scene_idx, scene) in scenes.iter_mut().enumerate() {
        let Some(layers) = scene.get_mut("layers").and_then(Value::as_array_mut) else {
            continue;
        };
        for (layer_idx, layer) in layers.iter_mut().enumerate() {
            let Some(lo) = layer.as_object_mut() else {
                continue;
            };
            if lo.get("type").and_then(Value::as_str) != Some("component") {
                continue;
            }
            let target_id = lo
                .get("componentSceneId")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            if let Some(&(_, w, h, _)) = scene_info.get(&target_id) {
                lo.insert("width".to_string(), serde_json::json!(w));
                lo.insert("height".to_string(), serde_json::json!(h));
            }
            let legacy_styles =
                lo.remove("legacyStyleOverrides").and_then(|v| v.as_bool()) == Some(true);
            if let Some(overrides_val) = lo.get_mut("componentOverrides") {
                let label =
                    format!("document.scenes[{scene_idx}].layers[{layer_idx}].componentOverrides");
                let overrides_map = overrides_val.as_object_mut().ok_or_else(|| {
                    SchemaError::validation(
                        &label,
                        "must be an object of component paths, each with the properties this instance overrides",
                    )
                })?;
                if overrides_map.len() > MAX_OVERRIDES_PER_INSTANCE {
                    return Err(SchemaError::validation(
                        &label,
                        format!(
                            "cannot hold more than {MAX_OVERRIDES_PER_INSTANCE} component paths"
                        ),
                    ));
                }
                total_override_entries += overrides_map.len();
                if total_override_entries > MAX_OVERRIDES_PER_DOCUMENT {
                    return Err(SchemaError::validation(
                        &label,
                        format!(
                            "a document cannot hold more than {MAX_OVERRIDES_PER_DOCUMENT} component overrides"
                        ),
                    ));
                }
                let mut empty_paths = Vec::new();
                for (comp_path, entry_val) in overrides_map.iter_mut() {
                    let segments: Vec<&str> = comp_path.split('/').collect();
                    if comp_path.is_empty()
                        || segments.len() > MAX_COMPONENT_PATH_SEGMENTS
                        || segments.iter().any(|s| !is_valid_id(s))
                    {
                        return Err(SchemaError::validation(
                            format!("{label}[{comp_path:?}]"),
                            "is not a component path",
                        ));
                    }
                    let entry = entry_val.as_object_mut().ok_or_else(|| {
                        SchemaError::validation(
                            format!("{label}[{comp_path:?}]"),
                            "must be an object with at least one overridden property",
                        )
                    })?;
                    if entry.is_empty() {
                        return Err(SchemaError::validation(
                            format!("{label}[{comp_path:?}]"),
                            "must be an object with at least one overridden property",
                        ));
                    }
                    if legacy_styles
                        && segments.len() == 1
                        && let Some(target_type) = scene_layer_types
                            .get(&target_id)
                            .and_then(|m| m.get(segments[0]))
                    {
                        strip_legacy_overrides_from_entry(entry, target_type);
                        if entry.is_empty() {
                            empty_paths.push(comp_path.clone());
                        }
                    }
                }
                for p in empty_paths {
                    overrides_map.remove(&p);
                }
                if overrides_map.is_empty() {
                    lo.remove("componentOverrides");
                }
            }
        }
    }

    Ok(())
}

fn normalize_shutter_angle(holder: &mut Map<String, Value>, path: &str) -> Result<(), SchemaError> {
    match holder.get("shutterAngle") {
        None | Some(Value::Null) => {
            holder.remove("shutterAngle");
            Ok(())
        }
        Some(v) => {
            require_number(Some(v), path, 0.0, MAX_SHUTTER_ANGLE)?;
            Ok(())
        }
    }
}

fn normalize_scene_finish(scene: &mut Map<String, Value>, path: &str) -> Result<(), SchemaError> {
    match scene.get("finish").cloned() {
        None | Some(Value::Null) | Some(Value::Bool(false)) => {
            scene.remove("finish");
            Ok(())
        }
        Some(Value::Bool(true)) => {
            scene.insert(
                "finish".to_string(),
                serde_json::json!({
                    "grain": 0.15,
                    "blackLift": 0.04,
                    "halation": 0.2,
                    "vignette": 0.3,
                    "soften": 0.5,
                }),
            );
            Ok(())
        }
        Some(Value::Object(obj)) => {
            let allowed = [
                "grain",
                "blackLift",
                "halation",
                "vignette",
                "soften",
                "haze",
            ];
            let mut out = Map::new();
            for (k, v) in obj {
                if !allowed.contains(&k.as_str()) {
                    return Err(SchemaError::validation(
                        format!("{path}.finish.{k}"),
                        "is not a finish part",
                    ));
                }
                if v.is_null() || v.as_bool() == Some(false) {
                    continue;
                }
                let n = require_number(Some(&v), &format!("{path}.finish.{k}"), 0.0, 1.0)?;
                if n > 0.0 {
                    out.insert(k, serde_json::json!(n));
                }
            }
            if out.is_empty() {
                scene.remove("finish");
            } else {
                scene.insert("finish".to_string(), Value::Object(out));
            }
            Ok(())
        }
        Some(_) => Err(SchemaError::validation(
            format!("{path}.finish"),
            "must be true or {grain, blackLift, halation, vignette, soften, haze}",
        )),
    }
}

fn normalize_scene_letterbox(
    scene: &mut Map<String, Value>,
    path: &str,
) -> Result<(), SchemaError> {
    match scene.get("letterbox") {
        None | Some(Value::Null) | Some(Value::Bool(false)) => {
            scene.remove("letterbox");
            Ok(())
        }
        Some(v) if v.as_f64() == Some(0.0) => {
            scene.remove("letterbox");
            Ok(())
        }
        Some(v) => {
            require_number(
                Some(v),
                &format!("{path}.letterbox"),
                LETTERBOX_MIN,
                LETTERBOX_MAX,
            )?;
            Ok(())
        }
    }
}

fn normalize_quality_layer_fields(
    layer: &mut Map<String, Value>,
    path: &str,
) -> Result<(), SchemaError> {
    let roles = [
        "headline",
        "subhead",
        "body",
        "caption",
        "cta",
        "label",
        "logo",
        "hero",
        "decor",
        "background",
        "ui",
        "music",
        "sfx",
    ];
    match layer.get("role") {
        None | Some(Value::Null) => {
            layer.remove("role");
        }
        Some(Value::String(s)) if s.is_empty() => {
            layer.remove("role");
        }
        Some(Value::String(s)) if roles.contains(&s.as_str()) => {}
        Some(_) => {
            return Err(SchemaError::validation(
                format!("{path}.role"),
                "must be a supported layer role",
            ));
        }
    }
    for key in ["perpetual", "allowOverlap"] {
        match layer.get(key) {
            None | Some(Value::Bool(false)) => {
                layer.remove(key);
            }
            Some(Value::Bool(true)) => {}
            Some(_) => {
                return Err(SchemaError::validation(
                    format!("{path}.{key}"),
                    "must be true or false",
                ));
            }
        }
    }
    Ok(())
}

fn normalize_quality_scene_fields(
    scene: &mut Map<String, Value>,
    path: &str,
) -> Result<(), SchemaError> {
    match scene.get("rests").cloned() {
        None | Some(Value::Null) => {
            scene.remove("rests");
        }
        Some(val) => {
            let arr = require_array(&val, &format!("{path}.rests"), MAX_RESTS)?;
            let mut rests: Vec<(f64, f64)> = Vec::with_capacity(arr.len());
            for (i, item) in arr.iter().enumerate() {
                let at_path = format!("{path}.rests[{i}]");
                let ro = require_object(item, &at_path)?;
                let at = require_number(ro.get("at"), &format!("{at_path}.at"), 0.0, MAX_TIME)?;
                let until =
                    require_number(ro.get("until"), &format!("{at_path}.until"), 0.0, MAX_TIME)?;
                if until <= at {
                    return Err(SchemaError::validation(
                        format!("{at_path}.until"),
                        "must be after at",
                    ));
                }
                rests.push((at, until));
            }
            rests.sort_by(|a, b| a.0.total_cmp(&b.0));
            for i in 1..rests.len() {
                if rests[i].0 <= rests[i - 1].1 {
                    return Err(SchemaError::validation(
                        format!("{path}.rests"),
                        "must not overlap or touch",
                    ));
                }
            }
            if rests.is_empty() {
                scene.remove("rests");
            } else {
                scene.insert(
                    "rests".to_string(),
                    Value::Array(
                        rests
                            .into_iter()
                            .map(|(at, until)| serde_json::json!({ "at": at, "until": until }))
                            .collect(),
                    ),
                );
            }
        }
    }

    if let Some(bend) = scene.get("timeBend").filter(|bend| !bend.is_null()) {
        let at = format!("{path}.timeBend.knots");
        let knots = require_object(bend, &format!("{path}.timeBend"))?.get("knots");
        let knots = require_array(knots.unwrap_or(&Value::Null), &at, MAX_BEND_KNOTS)?;
        let mut before = 0.0;
        for (i, knot) in knots.iter().enumerate() {
            let at = format!("{at}[{i}]");
            let knot = require_array(knot, &at, 3)?;
            before = require_number(knot.first(), &format!("{at}[0]"), before, MAX_TIME)?;
            require_number(knot.get(1), &format!("{at}[1]"), 0.0, f64::MAX)?;
            let most = MAX_BEND_SPEED;
            require_number(knot.get(2), &format!("{at}[2]"), -most, most)?;
        }
    }

    match scene.get("assertions").cloned() {
        None | Some(Value::Null) => {
            scene.remove("assertions");
        }
        Some(val) => {
            let arr = require_array(&val, &format!("{path}.assertions"), MAX_ASSERTIONS)?;
            if arr.is_empty() {
                scene.remove("assertions");
            } else {
                for (i, item) in arr.iter().enumerate() {
                    let at_path = format!("{path}.assertions[{i}]");
                    let ao = require_object(item, &at_path)?;
                    let ty = ao.get("type").and_then(Value::as_str).unwrap_or("");
                    if !matches!(ty, "visible_by" | "before" | "inside_frame") {
                        return Err(SchemaError::validation(
                            format!("{at_path}.type"),
                            "must be one of visible_by, before, inside_frame",
                        ));
                    }
                    let target = require_id(ao.get("target"), &format!("{at_path}.target"))?;
                    if ty == "visible_by" {
                        require_number(ao.get("time"), &format!("{at_path}.time"), 0.0, MAX_TIME)?;
                    } else if ty == "before" {
                        let other = require_id(ao.get("other"), &format!("{at_path}.other"))?;
                        if other == target {
                            return Err(SchemaError::validation(
                                format!("{at_path}.other"),
                                "must be a different layer from target",
                            ));
                        }
                    }
                }
            }
        }
    }
    Ok(())
}

fn normalize_quality_document_fields(doc: &mut Map<String, Value>) -> Result<(), SchemaError> {
    match doc.get("videoType") {
        None | Some(Value::Null) => {
            doc.remove("videoType");
        }
        Some(Value::String(s)) if s.is_empty() => {
            doc.remove("videoType");
        }
        Some(Value::String(s))
            if matches!(
                s.as_str(),
                "promo" | "ad" | "clip" | "explainer" | "sting" | "other"
            ) => {}
        Some(_) => {
            return Err(SchemaError::validation(
                "document.videoType",
                "must be one of promo, ad, clip, explainer, sting, other",
            ));
        }
    }

    match doc.get("rhythm").cloned() {
        None | Some(Value::Null) => {
            doc.remove("rhythm");
        }
        Some(val) => {
            let ro = require_object(&val, "document.rhythm")?;
            let bpm = require_number(ro.get("bpm"), "document.rhythm.bpm", 30.0, 300.0)?;
            let offset = if let Some(off) = ro.get("offset") {
                require_number(Some(off), "document.rhythm.offset", 0.0, MAX_TIME)?
            } else {
                0.0
            };
            doc.insert(
                "rhythm".to_string(),
                serde_json::json!({ "bpm": bpm, "offset": offset }),
            );
        }
    }

    match doc.get("checkWaivers").cloned() {
        None | Some(Value::Null) => {
            doc.remove("checkWaivers");
        }
        Some(val) => {
            let arr = require_array(&val, "document.checkWaivers", MAX_WAIVERS)?;
            if arr.is_empty() {
                doc.remove("checkWaivers");
            } else {
                let code_re = Regex::new(r"^[a-z][a-z0-9_]{1,40}$").expect("valid regex");
                let target_re = Regex::new(r"^(\*|[a-zA-Z0-9._:-]{1,128})$").expect("valid regex");
                let mut seen = HashSet::new();
                for (i, item) in arr.iter().enumerate() {
                    let p = format!("document.checkWaivers[{i}]");
                    let wo = require_object(item, &p)?;
                    let code = wo
                        .get("code")
                        .and_then(Value::as_str)
                        .filter(|s| code_re.is_match(s))
                        .ok_or_else(|| {
                            SchemaError::validation(format!("{p}.code"), "invalid code")
                        })?;
                    let target = wo
                        .get("target")
                        .and_then(Value::as_str)
                        .filter(|s| target_re.is_match(s))
                        .ok_or_else(|| {
                            SchemaError::validation(format!("{p}.target"), "invalid target")
                        })?;
                    let reason = require_string(wo.get("reason"), &format!("{p}.reason"), 500)?;
                    if reason.trim().is_empty() {
                        return Err(SchemaError::validation(
                            format!("{p}.reason"),
                            "must say why, in 1 to 500 characters",
                        ));
                    }
                    let detail = wo
                        .get("detail")
                        .and_then(Value::as_str)
                        .map(|s| s.trim().to_ascii_lowercase())
                        .unwrap_or_default();
                    if !seen.insert((code.to_string(), target.to_string(), detail)) {
                        return Err(SchemaError::validation(
                            p,
                            format!("repeats the waiver for {code} on {target}"),
                        ));
                    }
                }
            }
        }
    }

    match doc.get("cues").cloned() {
        None | Some(Value::Null) => {
            doc.remove("cues");
        }
        Some(val) => {
            let arr = require_array(&val, "document.cues", MAX_CUES)?;
            if arr.is_empty() {
                doc.remove("cues");
            } else {
                let cue_name_re =
                    Regex::new(r"^[a-zA-Z0-9][a-zA-Z0-9._-]{0,63}$").expect("valid regex");
                let mut names = HashSet::new();
                let mut normalized_cues: Vec<(f64, Value)> = Vec::with_capacity(arr.len());
                for (i, item) in arr.iter().enumerate() {
                    let p = format!("document.cues[{i}]");
                    let co = require_object(item, &p)?;
                    let name = co
                        .get("name")
                        .and_then(Value::as_str)
                        .filter(|s| cue_name_re.is_match(s))
                        .ok_or_else(|| {
                            SchemaError::validation(
                                format!("{p}.name"),
                                "must be 1 to 64 letters, digits, dots, dashes or underscores",
                            )
                        })?;
                    if !names.insert(name.to_string()) {
                        return Err(SchemaError::validation(
                            format!("{p}.name"),
                            format!("repeats the cue name {name}"),
                        ));
                    }
                    let time = require_number(co.get("time"), &format!("{p}.time"), 0.0, MAX_TIME)?;
                    let kind = co.get("kind").and_then(Value::as_str).unwrap_or("marker");
                    if !matches!(
                        kind,
                        "marker" | "beat" | "onset" | "accent" | "word" | "line"
                    ) {
                        return Err(SchemaError::validation(
                            format!("{p}.kind"),
                            "must be one of marker, beat, onset, accent, word, line",
                        ));
                    }
                    let mut out = co.clone();
                    out.insert("kind".to_string(), Value::String(kind.to_string()));
                    normalized_cues.push((time, Value::Object(out)));
                }
                normalized_cues.sort_by(|a, b| a.0.total_cmp(&b.0));
                doc.insert(
                    "cues".to_string(),
                    Value::Array(normalized_cues.into_iter().map(|(_, v)| v).collect()),
                );
            }
        }
    }

    match doc.get("clipLinks").cloned() {
        None | Some(Value::Null) => {
            doc.remove("clipLinks");
        }
        Some(val) => {
            let arr = require_array(&val, "document.clipLinks", MAX_CLIP_LINKS)?;
            if arr.is_empty() {
                doc.remove("clipLinks");
            } else {
                for (i, item) in arr.iter().enumerate() {
                    let p = format!("document.clipLinks[{i}]");
                    let lo = require_object(item, &p)?;
                    let a = require_string(lo.get("a"), &format!("{p}.a"), 2048)?;
                    let b = require_string(lo.get("b"), &format!("{p}.b"), 2048)?;
                    if a.is_empty() || b.is_empty() || a == b {
                        return Err(SchemaError::validation(
                            &p,
                            "must name two different files as a and b",
                        ));
                    }
                    require_number(
                        lo.get("lag"),
                        &format!("{p}.lag"),
                        -MAX_MEDIA_SECONDS,
                        MAX_MEDIA_SECONDS,
                    )?;
                    if let Some(conf) = lo.get("confidence") {
                        require_number(Some(conf), &format!("{p}.confidence"), 0.0, 1.0)?;
                    }
                }
            }
        }
    }

    Ok(())
}

fn normalize_brands(doc: &mut Map<String, Value>) -> Result<(), SchemaError> {
    match doc.get("brands").cloned() {
        None | Some(Value::Null) => {
            doc.remove("brands");
            Ok(())
        }
        Some(val) => {
            let arr = require_array(&val, "document.brands", MAX_BRANDS)?;
            if arr.is_empty() {
                doc.remove("brands");
                return Ok(());
            }
            let name_re = Regex::new(r"^[a-zA-Z0-9][a-zA-Z0-9._-]{0,47}$").expect("valid regex");
            let mut names = HashSet::new();
            for (i, item) in arr.iter().enumerate() {
                let p = format!("document.brands[{i}]");
                let bo = require_object(item, &p)?;
                let name = bo
                    .get("name")
                    .and_then(Value::as_str)
                    .filter(|s| name_re.is_match(s))
                    .ok_or_else(|| {
                        SchemaError::validation(
                            format!("{p}.name"),
                            "must be 1 to 48 letters, digits, dots, dashes or underscores",
                        )
                    })?;
                if !names.insert(name.to_string()) {
                    return Err(SchemaError::validation(
                        format!("{p}.name"),
                        format!("repeats the brand name {name}"),
                    ));
                }
            }
            Ok(())
        }
    }
}

fn normalize_block_scene_fields(
    scene: &mut Map<String, Value>,
    path: &str,
) -> Result<(), SchemaError> {
    if let Some(moves_val) = scene.get("moves") {
        if moves_val.is_null() {
            scene.remove("moves");
        } else {
            let arr = require_array(moves_val, &format!("{path}.moves"), MAX_MOVES)?;
            if arr.is_empty() {
                scene.remove("moves");
            }
        }
    }
    if let Some(tpl_val) = scene.get("template") {
        if tpl_val.is_null() {
            scene.remove("template");
        } else {
            let to = require_object(tpl_val, &format!("{path}.template"))?;
            let length = require_number(
                to.get("length"),
                &format!("{path}.template.length"),
                0.001,
                MAX_TIME,
            )?;
            let intro = require_number(
                to.get("intro"),
                &format!("{path}.template.intro"),
                0.0,
                MAX_TIME,
            )?;
            let outro = require_number(
                to.get("outro"),
                &format!("{path}.template.outro"),
                0.0,
                MAX_TIME,
            )?;
            if intro + outro >= length {
                return Err(SchemaError::validation(
                    format!("{path}.template"),
                    "intro and outro together must be shorter than the length",
                ));
            }
            if let Some(fields) = to.get("fields") {
                require_array(
                    fields,
                    &format!("{path}.template.fields"),
                    MAX_TEMPLATE_FIELDS,
                )?;
            }
        }
    }
    Ok(())
}

fn normalize_sources(doc: &mut Map<String, Value>) {
    let Some(Value::Array(raw_sources)) = doc.remove("sources") else {
        return;
    };
    let mut seen_lower = HashSet::new();
    let mut kept = Vec::new();
    for entry in raw_sources {
        let Some(obj) = entry.as_object() else {
            continue;
        };
        let (Some(raw_name), Some(raw_text)) = (
            obj.get("name").and_then(Value::as_str),
            obj.get("text").and_then(Value::as_str),
        ) else {
            continue;
        };
        let name: String = raw_name.trim().chars().take(SOURCE_MAX_NAME).collect();
        let text: String = raw_text.chars().take(SOURCE_MAX_TEXT).collect();
        if name.is_empty() || text.trim().is_empty() {
            continue;
        }
        let key = name.to_ascii_lowercase();
        if !seen_lower.insert(key) {
            continue;
        }
        kept.push(serde_json::json!({ "name": name, "text": text }));
        if kept.len() == SOURCE_MAX_COUNT {
            break;
        }
    }
    if !kept.is_empty() {
        doc.insert("sources".to_string(), Value::Array(kept));
    }
}

/// Normalize a single `out` or `in` text effect on a `change-text` or `counter` operation.
fn normalize_text_effect(
    raw: Option<&Value>,
    path: &str,
    side: &str,
) -> Result<Value, SchemaError> {
    let Some(val) = raw else {
        return Ok(Value::Null);
    };
    if val.is_null() {
        return Ok(Value::Null);
    }
    let obj = require_object(val, path)?;
    let allowed_fields = [
        "preset",
        "duration",
        "easing",
        "intensity",
        "unit",
        "stagger",
        "order",
        "orderSeed",
        "distance",
        "smoothing",
        "smoothingIntensity",
        "range",
    ];
    for key in obj.keys() {
        if !allowed_fields.contains(&key.as_str()) {
            return Err(SchemaError::validation(
                format!("{path}.{key}"),
                "is not a text effect setting",
            ));
        }
    }
    let preset = obj.get("preset").and_then(Value::as_str).unwrap_or("");
    let valid_presets: &[&str] = if side == "out" {
        &["fade-out", "shrink-out", "blur-out"]
    } else {
        &[
            "fade-in",
            "slide-up",
            "slide-down",
            "slide-left",
            "slide-right",
            "grow-in",
            "blur-in",
            "rotate-in",
        ]
    };
    if !valid_presets.contains(&preset) {
        return Err(SchemaError::validation(
            format!("{path}.preset"),
            format!(
                "must be one of {} (or set {side} to null for no effect)",
                valid_presets.join(", ")
            ),
        ));
    }
    let duration = if let Some(d) = obj.get("duration") {
        require_number(Some(d), &format!("{path}.duration"), 0.001, MAX_TIME)?
    } else {
        0.6
    };
    let easing = if let Some(e) = obj.get("easing") {
        EasingSpec::from_value(e)
            .map_err(|msg| SchemaError::validation(format!("{path}.easing"), msg))?
    } else {
        EasingSpec::Named("smooth".to_string())
    };
    let unit = obj.get("unit").and_then(Value::as_str).unwrap_or("layer");
    if !matches!(unit, "layer" | "letters" | "words" | "lines") {
        return Err(SchemaError::validation(
            format!("{path}.unit"),
            "must be layer, letters, words, or lines",
        ));
    }
    let stagger = if let Some(s) = obj.get("stagger") {
        require_number(Some(s), &format!("{path}.stagger"), 0.0, 60.0)?
    } else {
        0.0
    };
    let order = obj
        .get("order")
        .and_then(Value::as_str)
        .unwrap_or("forward");
    if !matches!(
        order,
        "forward" | "reverse" | "center-out" | "edges-in" | "random"
    ) {
        return Err(SchemaError::validation(
            format!("{path}.order"),
            "must be forward, reverse, center-out, edges-in, random",
        ));
    }

    let mut out = Map::new();
    out.insert("preset".to_string(), Value::String(preset.to_string()));
    out.insert("duration".to_string(), serde_json::json!(duration));
    out.insert("easing".to_string(), easing.to_value());
    out.insert("unit".to_string(), Value::String(unit.to_string()));
    out.insert("stagger".to_string(), serde_json::json!(stagger));
    out.insert("order".to_string(), Value::String(order.to_string()));

    if let Some(seed_val) = obj.get("orderSeed")
        && !seed_val.is_null()
    {
        if order != "random" {
            return Err(SchemaError::validation(
                format!("{path}.orderSeed"),
                "only seeds order random",
            ));
        }
        let seed = require_integer(
            Some(seed_val),
            &format!("{path}.orderSeed"),
            0,
            4_294_967_295,
        )?;
        out.insert("orderSeed".to_string(), serde_json::json!(seed));
    }
    if let Some(int_val) = obj.get("intensity") {
        let i = require_integer(Some(int_val), &format!("{path}.intensity"), 0, 100)?;
        out.insert("intensity".to_string(), serde_json::json!(i));
    }
    if let Some(sm_val) = obj.get("smoothing")
        && !sm_val.is_null()
    {
        let sm = EasingSpec::from_value(sm_val)
            .map_err(|msg| SchemaError::validation(format!("{path}.smoothing"), msg))?;
        out.insert("smoothing".to_string(), sm.to_value());
    }
    if let Some(smi_val) = obj.get("smoothingIntensity")
        && !smi_val.is_null()
    {
        let i = require_integer(Some(smi_val), &format!("{path}.smoothingIntensity"), 0, 100)?;
        out.insert("smoothingIntensity".to_string(), serde_json::json!(i));
    }
    if let Some(range_val) = obj.get("range")
        && !range_val.is_null()
    {
        if unit == "layer" {
            return Err(SchemaError::validation(
                format!("{path}.range"),
                "requires a unit of letters, words or lines",
            ));
        }
        out.insert("range".to_string(), range_val.clone());
    }
    let is_slide = matches!(
        preset,
        "slide-up" | "slide-down" | "slide-left" | "slide-right"
    );
    if is_slide {
        let dist = if let Some(d) = obj.get("distance") {
            require_number(Some(d), &format!("{path}.distance"), 0.0, 1_000_000.0)?
        } else {
            80.0
        };
        out.insert("distance".to_string(), serde_json::json!(dist));
    } else if obj.contains_key("distance") {
        return Err(SchemaError::validation(
            format!("{path}.distance"),
            "only a Slide effect has a distance",
        ));
    }

    Ok(Value::Object(out))
}

struct EffectCatalogSpec {
    kind: String,
    easing: String,
    keep_still: Option<String>,
    defaults: Map<String, Value>,
}

/// Complete effect catalog defaults so omitted `easing`, `keepStill`, and `to` parameter
/// values normalize consistently.
fn effect_catalog() -> &'static HashMap<String, EffectCatalogSpec> {
    static CATALOG: OnceLock<HashMap<String, EffectCatalogSpec>> = OnceLock::new();
    CATALOG.get_or_init(|| {
        const RAW: &str = r##"[
{"key":"bulge","kind":"value","easing":"linear","keepStill":null,"defaults":{"amount":1}},
{"key":"displacement","kind":"value","easing":"linear","keepStill":null,"defaults":{"amplitude":10,"offset":1,"repeat":1,"direction":"horizontal"}},
{"key":"fluid-warp","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"amount":10,"noiseScale":1,"octaves":2,"speed":1,"contain":false}},
{"key":"fluted-glass","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"columns":12,"strength":0.45,"glowStrength":0.01,"glowWidth":0.4}},
{"key":"noise-warp","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"amount":26,"noiseScale":1,"speed":1,"contain":true}},
{"key":"ripple","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"speed":0.6,"strength":0.03,"frequency":6,"centerX":0.5,"centerY":0.5,"falloff":1.2,"sharpness":1}},
{"key":"twirl","kind":"value","easing":"linear","keepStill":null,"defaults":{"angle":180,"radius":0.5,"centerX":0.5,"centerY":0.5}},
{"key":"dithering","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"darkColor":"#000000","lightColor":"#FFFFFF","subdivisions":200,"contrast":1.2}},
{"key":"dot-grid","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"gridRepetition":40,"dotScale":7,"contrast":1.1,"shadowColor":"#2A2A30","highlightColor":"#F5EFE4","invertDetection":false}},
{"key":"duotone","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"midpoint":0.5,"contrast":0.9,"shadowColor":"#1400FF","highlightColor":"#FFE4E4","keep":"none","keepColor":"#E0A080","keepRange":0,"keepAmount":0.6}},
{"key":"luma-highlight","kind":"ranged","easing":"smooth","keepStill":null,"defaults":{"lumaThreshold":0.25,"fuzzWidth":0.2,"fuzzIntensity":0.5,"color":"#FFFFFF"}},
{"key":"noise-mask","kind":"ranged","easing":"smooth","keepStill":null,"defaults":{"threshold":0,"scale":0.55,"seed":0,"octaves":4,"edgeSoftness":0.06,"cellSize":0}},
{"key":"pixelate","kind":"ranged","easing":"smooth","keepStill":null,"defaults":{"pixelSize":25,"pixelSizeStep":1,"noiseScale":1,"noiseThreshold":0.5,"noiseEnabled":false}},
{"key":"threshold-color","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"contrast":1.25,"defaultColor":"#6F6645","colorThreshold":0.5,"softness":0,"invertLuma":true}},
{"key":"tritone","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"threshold1":0.33,"threshold2":0.66,"softness":0.35,"contrast":1,"shadowColor":"#1A1033","midtoneColor":"#E94F64","highlightColor":"#FFE9B0","keep":"none","keepColor":"#E0A080","keepRange":0,"keepAmount":0.6}},
{"key":"rgb-shift","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"amount":0.25,"direction":0,"overflow":false}},
{"key":"edge-lines","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"color":"#FFFFFF","width":"auto","threshold":"auto","background":"keep","smooth":1,"dim":0.7}},
{"key":"grain","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"amount":0.35,"size":1.5,"seed":0,"monochrome":true,"animated":true,"rate":30}},
{"key":"vignette","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"amount":0.5,"midpoint":0.6,"roundness":0,"feather":0.6,"color":"#000000"}},
{"key":"speed-lines","kind":"ranged","easing":"linear","keepStill":"off","defaults":{"count":60,"thickness":4,"taper":1,"variation":0.6,"color":"#FFFFFF","opacity":0.85,"rate":0,"seed":0,"blend":"normal","angle":180,"length":0.35,"speed":2.5}},
{"key":"impact-lines","kind":"ranged","easing":"linear","keepStill":"off","defaults":{"count":90,"thickness":14,"taper":1,"variation":0.6,"color":"#FFFFFF","opacity":0.85,"rate":12,"seed":0,"blend":"normal","centerX":0.5,"centerY":0.5,"inner":0.45}},
{"key":"film-burn","kind":"ranged","easing":"linear","keepStill":"off","defaults":{"amount":0.9,"edge":"left","reach":0.5,"scale":1,"speed":0.6,"rate":24,"deep":"#8C1406","mid":"#FF6A13","hot":"#FFE08A","seed":0,"blend":"screen"}},
{"key":"invert","kind":"ranged","easing":"linear","keepStill":"off","defaults":{"amount":1,"keepHue":false}},
{"key":"lightning","kind":"ranged","easing":"linear","keepStill":"off","defaults":{"bolts":3,"branches":3,"jag":0.3,"thickness":10,"taper":0.4,"color":"#EAF0FF","core":"#FFFFFF","glow":0.6,"opacity":1,"rate":12,"life":1,"flash":0,"breaks":0,"seed":0,"blend":"screen"}},
{"key":"3d-orbit","kind":"ranged","easing":"smooth","keepStill":null,"defaults":{"rotateY":0,"rotateX":0,"rotateZ":0,"pivotZ":5,"perspective":0.45,"cameraDistance":4.5,"showFront":true,"showBack":true}},
{"key":"card-flip","kind":"ranged","easing":"smooth","keepStill":null,"defaults":{"rotationY":360,"rotationX":0,"rotationZ":0,"pivotX":0,"pivotY":0,"perspective":0.45,"frontFace":true,"backFace":true}},
{"key":"color-grade","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"stops":0,"brightness":1,"contrast":1,"saturation":1}},
{"key":"color-remover","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"targetColor":"#00FF00","range":0.18,"softness":0.18}},
{"key":"grid-scroll-x","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"repeatX":5,"repeatY":5,"gapX":60,"gapY":60,"baseSpeed":0.25,"speedVariation":0.5,"lineOffset":0.5,"scaleFactor":0.7}},
{"key":"grid-scroll-y","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"repeatX":5,"repeatY":5,"gapX":60,"gapY":60,"baseSpeed":0.25,"speedVariation":0.5,"lineOffset":0.5,"scaleFactor":0.7}},
{"key":"inward-echoes","kind":"ranged","easing":"smooth","keepStill":null,"defaults":{"scaleDown":0.3,"repeatCount":5,"centerX":0.5,"centerY":0.5}},
{"key":"noise-tile","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"repetitionsX":5,"repetitionsY":5,"gapX":12,"gapY":12,"scale":1,"noiseScale":1.5,"noiseMoveX":0.6,"noiseMoveY":0.4,"fps":12,"threshold":0.45,"seedOffset":0}},
{"key":"radial-repeat-blur","kind":"ranged","easing":"smooth","keepStill":null,"defaults":{"angle":300,"centerX":1,"blurAmount":0.18,"repeats":40,"edgeFalloff":0.5,"centerY":0}},
{"key":"wiggle","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"wiggleX":3,"wiggleY":3,"speed":3,"angle":0,"seed":1}},
{"key":"deblock","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"radius":4,"threshold":0.016}},
{"key":"sharpen","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"amount":0.8,"radius":1.2}},
{"key":"deband","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"radius":10,"threshold":0.02,"grain":1.5}},
{"key":"echo","kind":"ranged","easing":"linear","keepStill":"off","defaults":{"count":4,"every":0.0667,"decay":0.6,"mode":"screen"}},
{"key":"embers","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"count":150,"size":8,"speed":150,"direction":0,"spread":30,"gravity":0,"wind":10,"turbulence":20,"lifetime":7,"color":"#FFD36B","color2":"#FF4A12","opacity":1,"softness":0.5,"glow":0.8,"flicker":0.4,"trail":0,"emitter":"bottom","originX":0.5,"originY":0.5,"prewarm":true,"seed":1,"loop":0}},
{"key":"sparks","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"count":220,"size":3,"speed":520,"direction":0,"spread":70,"gravity":900,"wind":0,"turbulence":0,"lifetime":1.1,"color":"#FFF6D0","color2":"#FF7A1A","opacity":1,"softness":0.2,"glow":0.5,"flicker":0.6,"trail":0.06,"emitter":"point","originX":0.5,"originY":0.85,"prewarm":true,"seed":1,"loop":0}},
{"key":"snow","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"count":300,"size":9,"speed":70,"direction":180,"spread":20,"gravity":0,"wind":25,"turbulence":22,"lifetime":10,"color":"#FFFFFF","color2":"#DCE8FF","opacity":0.9,"softness":0.7,"glow":0,"flicker":0,"trail":0,"emitter":"area","originX":0.5,"originY":0.5,"prewarm":true,"seed":1,"loop":0}},
{"key":"dust","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"count":160,"size":5,"speed":12,"direction":0,"spread":360,"gravity":0,"wind":6,"turbulence":30,"lifetime":6,"color":"#FFF4DC","color2":"#FFD9A0","opacity":0.85,"softness":0.5,"glow":0.5,"flicker":0.3,"trail":0,"emitter":"area","originX":0.5,"originY":0.5,"prewarm":true,"seed":1,"loop":0}},
{"key":"rain","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"count":400,"size":1.5,"speed":1400,"direction":185,"spread":3,"gravity":0,"wind":0,"turbulence":0,"lifetime":1.2,"color":"#CFE3FF","color2":"#FFFFFF","opacity":0.5,"softness":0,"glow":0,"flicker":0,"trail":0.035,"emitter":"area","originX":0.5,"originY":0.5,"prewarm":true,"seed":1,"loop":0}},
{"key":"streaks","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"count":1400,"size":2.5,"speed":420,"direction":180,"spread":0,"gravity":0,"wind":0,"turbulence":0,"lifetime":4,"color":"#1C9E70","color2":"#D4FFE9","opacity":0.9,"softness":0.3,"glow":0.6,"flicker":0.15,"trail":0.45,"variation":0.8,"haze":0.12,"emitter":"area","originX":0.5,"originY":0.5,"prewarm":true,"seed":1,"loop":0}},
{"key":"bokeh","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"count":30,"size":90,"speed":14,"direction":0,"spread":360,"gravity":0,"wind":0,"turbulence":25,"lifetime":8,"color":"#FFC27A","color2":"#7FD0FF","opacity":0.45,"softness":0.25,"glow":0,"flicker":0.2,"trail":0,"emitter":"area","originX":0.5,"originY":0.5,"prewarm":true,"seed":1,"loop":0}},
{"key":"fog","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"count":14,"size":700,"speed":20,"direction":90,"spread":30,"wind":0,"turbulence":40,"lifetime":14,"color":"#D9DFE6","color2":"#B4BECA","opacity":0.18,"flicker":0,"prewarm":true,"seed":1,"loop":0}},
{"key":"light-leaks","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"count":4,"size":1100,"speed":60,"direction":90,"spread":40,"wind":0,"turbulence":60,"lifetime":5,"color":"#FF5A1F","color2":"#FFC94D","opacity":0.75,"flicker":0.2,"prewarm":true,"seed":1,"loop":0}},
{"key":"curves","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"master":[[0,0],[1,1]],"red":[[0,0],[1,1]],"green":[[0,0],[1,1]],"blue":[[0,0],[1,1]],"strength":1}},
{"key":"lut","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"lut":null,"strength":1}},
{"key":"hue-saturation","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"hue":0,"saturation":1,"lightness":0,"colorize":false,"tint":"#C8935A"}},
{"key":"white-balance","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"temperature":0,"tint":0}},
{"key":"color-wheels","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"lift":0,"liftRed":0,"liftGreen":0,"liftBlue":0,"gamma":1,"gammaRed":0,"gammaGreen":0,"gammaBlue":0,"gain":1,"gainRed":0,"gainGreen":0,"gainBlue":0}},
{"key":"keep-color","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"targetColor":"#FF0000","hueRange":25,"softness":15,"amount":1}},
{"key":"color-ranges","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"redHue":0,"redSaturation":0,"redLightness":0,"orangeHue":0,"orangeSaturation":0,"orangeLightness":0,"yellowHue":0,"yellowSaturation":0,"yellowLightness":0,"greenHue":0,"greenSaturation":0,"greenLightness":0,"aquaHue":0,"aquaSaturation":0,"aquaLightness":0,"blueHue":0,"blueSaturation":0,"blueLightness":0,"purpleHue":0,"purpleSaturation":0,"purpleLightness":0,"magentaHue":0,"magentaSaturation":0,"magentaLightness":0,"highlights":0,"shadows":0}},
{"key":"color-look","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"look":"matte","amount":1}},
{"key":"directional-blur","kind":"value","easing":"linear","keepStill":null,"defaults":{"length":80,"angle":0}},
{"key":"zoom-blur","kind":"value","easing":"linear","keepStill":null,"defaults":{"amount":0.3,"centerX":0.5,"centerY":0.5}},
{"key":"spin-blur","kind":"value","easing":"linear","keepStill":null,"defaults":{"angle":20,"centerX":0.5,"centerY":0.5}},
{"key":"focus-band","kind":"value","easing":"linear","keepStill":null,"defaults":{"shape":"line","centerX":0.5,"centerY":0.5,"angle":0,"width":0.12,"height":0.25,"maxBlur":12,"falloff":0.25}},
{"key":"edge-fill","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"mode":"mirror","extend":0.5}},
{"key":"mirror","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"angle":0,"centerX":0.5,"centerY":0.5}},
{"key":"kaleidoscope","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"segments":6,"angle":0,"centerX":0.5,"centerY":0.5}},
{"key":"field","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"use":"alpha","expression":"noise(u*10, v*10)*0.7 + noise(u*40, v*40)*0.3","expressionY":"","amount":20,"threshold":0.5,"softness":0.05,"color":"#000000","a":0,"b":0,"c":0,"seed":0,"grid":128}},
{"key":"glow","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"strength":1,"radius":24,"passes":1,"threshold":"auto","softness":0.2,"color":"#FFFFFF","colorMix":0}},
{"key":"light-rays","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"strength":1,"length":0.4,"decay":0.6,"centerX":0.5,"centerY":0.5,"source":"bright","lightSize":0.4,"threshold":0.7,"softness":0.2,"color":"#FFFFFF","colorMix":0}},
{"key":"lens-flare","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"style":"glint","x":0.3,"y":0.3,"strength":1,"size":1,"angle":0,"color":"#FFC890"}},
{"key":"rim-light","kind":"ranged","easing":"linear","keepStill":null,"defaults":{"color":"auto","width":"auto","angle":"auto","spread":20,"intensity":1,"edge":"inside","style":"even","lobeSize":100,"crawl":40,"smooth":"auto","core":0.3,"lightOnly":false,"openEdges":"frame"}},
{"key":"mosaic","kind":"ranged","easing":"smooth","keepStill":null,"defaults":{"progress":1,"cell":30,"gap":9,"radius":2,"order":"clusters","angle":0,"merges":2,"dots":2,"outline":0,"outlineColor":"#000000","seed":1}}
]"##;
        let entries: Vec<Value> = serde_json::from_str(RAW).expect("valid effect catalog JSON");
        let mut map = HashMap::with_capacity(entries.len());
        for entry in entries {
            let key = entry["key"].as_str().unwrap().to_string();
            let kind = entry["kind"].as_str().unwrap().to_string();
            let easing = entry["easing"].as_str().unwrap().to_string();
            let keep_still = entry["keepStill"].as_str().map(String::from);
            let defaults = entry["defaults"].as_object().cloned().unwrap_or_default();
            map.insert(
                key,
                EffectCatalogSpec {
                    kind,
                    easing,
                    keep_still,
                    defaults,
                },
            );
        }
        map
    })
}

/// Convenience helper for converting a parsed `Document` back to a compact JSON string.
pub fn serialize_document(doc: &Document) -> Result<String, SchemaError> {
    Ok(serde_json::to_string(doc)?)
}

/// Helper for converting `BTreeMap` values cleanly (re-exported for callers inspecting overrides).
pub fn empty_extra() -> BTreeMap<String, Value> {
    BTreeMap::new()
}
