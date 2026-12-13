//! Sequential persisted document migrations v1 -> v6, ported 1:1 from `engine/documentMigration.js`.

use std::sync::OnceLock;

use regex_lite::Regex;
use serde_json::{Map, Value};

use crate::limits::{DOCUMENT_VERSION, VERSION_1_FONT_SIZE};

fn zero_alpha_hex_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"(?i)^#(?:[0-9a-f]{3}0|[0-9a-f]{6}00)$").expect("valid zero-alpha hex regex")
    })
}

/// Convert version-1 pixel letter spacing to version-2 percentage of font size (`engine/letterSpacing.js`).
fn letter_spacing_percent(pixels: f64, font_size: f64) -> f64 {
    let effective = if !font_size.is_finite() || font_size == 0.0 {
        24.0
    } else {
        font_size.max(0.1)
    };
    (pixels / effective) * 100.0
}

/// v1 -> v2 for one layer: `letterSpacing` pixels -> % of `fontSize` (default 48).
fn layer_to_version_2(mut layer: Value) -> Value {
    let Some(obj) = layer.as_object_mut() else {
        return layer;
    };
    if obj.get("type").and_then(Value::as_str) != Some("text") {
        return layer;
    }
    let Some(spacing) = obj
        .get("letterSpacing")
        .and_then(Value::as_f64)
        .filter(|&n| n.is_finite() && n != 0.0)
    else {
        return layer;
    };
    let font_size = obj
        .get("fontSize")
        .and_then(Value::as_f64)
        .unwrap_or(VERSION_1_FONT_SIZE);
    obj.insert(
        "letterSpacing".to_string(),
        serde_json::json!(letter_spacing_percent(spacing, font_size)),
    );
    layer
}

/// v2 -> v3 for one scene: `backgroundEnabled` from transparent hex, `backgroundAnimations: []`.
fn scene_to_version_3(mut scene: Value) -> Value {
    let Some(obj) = scene.as_object_mut() else {
        return scene;
    };
    // Already crossed v2 -> v3 boundary.
    if obj.get("backgroundEnabled").is_some_and(Value::is_boolean) {
        return scene;
    }

    let mut background_enabled = true;
    if let Some(bg_str) = obj.get("background").and_then(Value::as_str) {
        if zero_alpha_hex_regex().is_match(bg_str) {
            background_enabled = false;
            let replacement = if bg_str.eq_ignore_ascii_case("#00000000") {
                "#ffffff".to_string()
            } else if bg_str.len() == 9 {
                bg_str[..7].to_string()
            } else {
                bg_str[..4].to_string()
            };
            obj.insert("background".to_string(), Value::String(replacement));
        }
    }

    obj.insert(
        "backgroundEnabled".to_string(),
        Value::Bool(background_enabled),
    );
    if !obj.contains_key("backgroundAnimations") {
        obj.insert("backgroundAnimations".to_string(), Value::Array(Vec::new()));
    }
    scene
}

fn is_truthy_json(val: &Value) -> bool {
    match val {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Value::String(s) => !s.is_empty(),
        Value::Array(_) | Value::Object(_) => true,
    }
}

/// v3 -> v4 for one layer: `inactiveBoxStyles` on media/group layers, `legacyStyleOverrides: true` on component instances.
fn layer_to_version_4(mut layer: Value) -> Value {
    let Some(obj) = layer.as_object_mut() else {
        return layer;
    };
    let layer_type = obj.get("type").and_then(Value::as_str).unwrap_or("");
    match layer_type {
        "group" => {
            obj.insert(
                "inactiveBoxStyles".to_string(),
                serde_json::json!(["fill", "stroke", "corners"]),
            );
        }
        "image" | "video" => {
            obj.insert(
                "inactiveBoxStyles".to_string(),
                serde_json::json!(["stroke", "corners"]),
            );
        }
        "component" => {
            if obj.get("componentOverrides").is_some_and(is_truthy_json) {
                obj.insert("legacyStyleOverrides".to_string(), Value::Bool(true));
            }
        }
        _ => {}
    }
    layer
}

fn apply_layer_step(layer: Value, step: u32) -> Value {
    match step {
        1 => layer_to_version_2(layer),
        3 => layer_to_version_4(layer),
        // Steps 2 (scene-only), 4 (composed groups), 5 (effect operations) make no layer mutations.
        _ => layer,
    }
}

/// Migrate a single scene from `from_version` up to `DOCUMENT_VERSION` (`6`).
pub fn migrate_scene_value(mut scene: Value, from_version: u32) -> Value {
    if !scene.is_object() || !(1..DOCUMENT_VERSION).contains(&from_version) {
        return scene;
    }
    for step in from_version..DOCUMENT_VERSION {
        if matches!(step, 1 | 3) {
            if let Some(obj) = scene.as_object_mut() {
                if let Some(Value::Array(layers)) = obj.remove("layers") {
                    let migrated = layers
                        .into_iter()
                        .map(|layer| apply_layer_step(layer, step))
                        .collect();
                    obj.insert("layers".to_string(), Value::Array(migrated));
                }
            }
        }
        if step == 2 {
            scene = scene_to_version_3(scene);
        }
    }
    scene
}

/// Migrate a clipboard layer list from `from_version` up to `DOCUMENT_VERSION` (`6`).
pub fn migrate_layers_value(layers: Value, from_version: u32) -> Value {
    let Value::Array(mut list) = layers else {
        return layers;
    };
    if !(1..DOCUMENT_VERSION).contains(&from_version) {
        return Value::Array(list);
    }
    for step in from_version..DOCUMENT_VERSION {
        if matches!(step, 1 | 3) {
            list = list
                .into_iter()
                .map(|layer| apply_layer_step(layer, step))
                .collect();
        }
    }
    Value::Array(list)
}

/// Sequentially migrate a raw document JSON value from version 1..5 to version 6.
/// Documents already at version 6, unknown versions, or non-objects are returned unchanged.
pub fn migrate_document_value(mut value: Value) -> Value {
    let Some(obj) = value.as_object_mut() else {
        return value;
    };
    let Some(version) = obj
        .get("version")
        .and_then(Value::as_u64)
        .and_then(|v| u32::try_from(v).ok())
    else {
        return value;
    };
    // Only known historical versions (1..6) migrate.
    if !(1..DOCUMENT_VERSION).contains(&version) {
        return value;
    }

    if let Some(Value::Array(scenes)) = obj.remove("scenes") {
        let migrated: Vec<Value> = scenes
            .into_iter()
            .map(|scene| migrate_scene_value(scene, version))
            .collect();
        obj.insert("scenes".to_string(), Value::Array(migrated));
    }
    obj.insert("version".to_string(), serde_json::json!(DOCUMENT_VERSION));
    value
}

/// Helper used during v3 -> v4 component override normalization (`engine/boxStyles.js`).
pub(crate) fn is_legacy_style_override(layer_type: &str, key: &str) -> bool {
    match layer_type {
        "group" => matches!(
            key,
            "fill" | "fillEnabled" | "stroke" | "strokeWidth" | "strokeAlign" | "radius" | "cornerRadii" | "clipContent"
        ),
        "image" | "video" => matches!(
            key,
            "stroke" | "strokeWidth" | "strokeAlign" | "radius" | "cornerRadii"
        ),
        _ => false,
    }
}

/// Filter legacy style overrides out of a component override map when `legacyStyleOverrides: true` was set.
pub(crate) fn strip_legacy_overrides_from_entry(
    entry: &mut Map<String, Value>,
    target_layer_type: &str,
) {
    entry.retain(|k, _| !is_legacy_style_override(target_layer_type, k));
}
