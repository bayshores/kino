//! Pre-migration JSON tree validation and shared field validators,
//! ported 1:1 from `engine/validate.js` and `engine/paintValidation.js`.

use std::collections::HashSet;
use std::sync::OnceLock;

use regex_lite::Regex;
use serde_json::{Map, Value};

use crate::SchemaError;
use crate::limits::{
    MAX_DOCUMENT_BYTES, MAX_GRADIENT_STOPS, MAX_NUMBER_ABS, MAX_OBJECT_KEYS, MAX_STRING_LENGTH,
    MAX_TREE_DEPTH, MAX_TREE_NODES, UNSAFE_KEYS,
};

pub fn id_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-zA-Z0-9._:-]{1,128}$").expect("valid ID regex"))
}

pub fn color_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(r"^#(?:[0-9a-fA-F]{3}|[0-9a-fA-F]{4}|[0-9a-fA-F]{6}|[0-9a-fA-F]{8})$")
            .expect("valid color regex")
    })
}

pub fn font_source_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| {
        Regex::new(
            r"(?i)^/api/(?:(?:media/[a-f0-9-]{36})|(?:fonts/[a-z0-9_-][a-z0-9._-]*))\.(?:ttf|otf|woff|woff2)$",
        )
        .expect("valid font source regex")
    })
}

pub fn blend_mode_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"^[a-z-]{1,64}$").expect("valid blend mode regex"))
}

pub fn script_url_regex() -> &'static Regex {
    static RE: OnceLock<Regex> = OnceLock::new();
    RE.get_or_init(|| Regex::new(r"(?i)^\s*(?:javascript|vbscript):").expect("valid regex"))
}

pub fn is_valid_id(value: &str) -> bool {
    id_regex().is_match(value)
}

pub fn is_valid_color(value: &str) -> bool {
    color_regex().is_match(value)
}

pub fn is_valid_font_source(value: &str) -> bool {
    value.is_empty()
        || (value.len() <= 512 && !value.contains("..") && font_source_regex().is_match(value))
}

/// Enforce tree node, depth, string size, finite/bounded number, and unsafe-key limits BEFORE migration.
/// Mirrors `safeClone` in `engine/validate.js`.
pub fn validate_json_tree(value: &Value) -> Result<(), SchemaError> {
    let mut nodes = 0usize;
    let mut string_units = 0usize;

    fn visit(
        current: &Value,
        path: &str,
        depth: usize,
        nodes: &mut usize,
        string_units: &mut usize,
    ) -> Result<(), SchemaError> {
        *nodes += 1;
        if *nodes > MAX_TREE_NODES {
            return Err(SchemaError::validation(
                path,
                "document contains too many values",
            ));
        }
        if depth > MAX_TREE_DEPTH {
            return Err(SchemaError::validation(
                path,
                "document is nested too deeply",
            ));
        }

        match current {
            Value::Null | Value::Bool(_) => Ok(()),
            Value::String(s) => {
                *string_units = string_units.saturating_add(s.len());
                if s.len() > MAX_STRING_LENGTH || *string_units > MAX_DOCUMENT_BYTES {
                    return Err(SchemaError::validation(
                        path,
                        "text exceeds the document size limit",
                    ));
                }
                Ok(())
            }
            Value::Number(n) => {
                let Some(f) = n.as_f64() else {
                    return Err(SchemaError::validation(
                        path,
                        "numbers must be finite and within the supported range",
                    ));
                };
                if !f.is_finite() || f.abs() > MAX_NUMBER_ABS {
                    return Err(SchemaError::validation(
                        path,
                        "numbers must be finite and within the supported range",
                    ));
                }
                Ok(())
            }
            Value::Array(arr) => {
                if arr.len() > MAX_TREE_NODES {
                    return Err(SchemaError::validation(
                        path,
                        "array contains too many values",
                    ));
                }
                for (index, item) in arr.iter().enumerate() {
                    let child_path = format!("{path}[{index}]");
                    visit(item, &child_path, depth + 1, nodes, string_units)?;
                }
                Ok(())
            }
            Value::Object(map) => {
                if map.len() > MAX_OBJECT_KEYS {
                    return Err(SchemaError::validation(
                        path,
                        "object contains too many fields",
                    ));
                }
                for (key, val) in map {
                    if UNSAFE_KEYS.contains(&key.as_str()) {
                        return Err(SchemaError::validation(
                            format!("{path}.{key}"),
                            "unsafe field name",
                        ));
                    }
                    *string_units = string_units.saturating_add(key.len());
                    if *string_units > MAX_DOCUMENT_BYTES {
                        return Err(SchemaError::validation(
                            path,
                            "text exceeds the document size limit",
                        ));
                    }
                    let child_path = format!("{path}.{key}");
                    visit(val, &child_path, depth + 1, nodes, string_units)?;
                }
                Ok(())
            }
        }
    }

    visit(value, "document", 0, &mut nodes, &mut string_units)
}

pub fn require_object<'a>(
    value: &'a Value,
    path: &str,
) -> Result<&'a Map<String, Value>, SchemaError> {
    value
        .as_object()
        .ok_or_else(|| SchemaError::validation(path, "must be an object"))
}

pub fn require_array<'a>(
    value: &'a Value,
    path: &str,
    max_length: usize,
) -> Result<&'a Vec<Value>, SchemaError> {
    let arr = value
        .as_array()
        .ok_or_else(|| SchemaError::validation(path, "must be an array"))?;
    if arr.len() > max_length {
        return Err(SchemaError::validation(
            path,
            format!("cannot contain more than {max_length} items"),
        ));
    }
    Ok(arr)
}

pub fn require_id(value: Option<&Value>, path: &str) -> Result<String, SchemaError> {
    let s = value.and_then(Value::as_str).ok_or_else(|| {
        SchemaError::validation(
            path,
            "must be a non-empty ID containing only letters, numbers, dot, underscore, colon, or hyphen",
        )
    })?;
    if !is_valid_id(s) {
        return Err(SchemaError::validation(
            path,
            "must be a non-empty ID containing only letters, numbers, dot, underscore, colon, or hyphen",
        ));
    }
    Ok(s.to_string())
}

pub fn require_string(
    value: Option<&Value>,
    path: &str,
    max_length: usize,
) -> Result<String, SchemaError> {
    let s = value
        .and_then(Value::as_str)
        .ok_or_else(|| SchemaError::validation(path, "must be text"))?;
    if s.len() > max_length {
        return Err(SchemaError::validation(
            path,
            format!("cannot exceed {max_length} characters"),
        ));
    }
    Ok(s.to_string())
}

pub fn require_number(
    value: Option<&Value>,
    path: &str,
    min: f64,
    max: f64,
) -> Result<f64, SchemaError> {
    let n = value.and_then(Value::as_f64).ok_or_else(|| {
        SchemaError::validation(path, format!("must be a finite number from {min} to {max}"))
    })?;
    if !n.is_finite() || n < min || n > max {
        return Err(SchemaError::validation(
            path,
            format!("must be a finite number from {min} to {max}"),
        ));
    }
    Ok(n)
}

pub fn require_integer(
    value: Option<&Value>,
    path: &str,
    min: i64,
    max: i64,
) -> Result<i64, SchemaError> {
    let n = require_number(value, path, min as f64, max as f64)?;
    if n.fract() != 0.0 {
        return Err(SchemaError::validation(
            path,
            format!("must be an integer from {min} to {max}"),
        ));
    }
    Ok(n as i64)
}

pub fn require_bool(value: Option<&Value>, path: &str) -> Result<bool, SchemaError> {
    value
        .and_then(Value::as_bool)
        .ok_or_else(|| SchemaError::validation(path, "must be true or false"))
}

pub fn require_color(value: Option<&Value>, path: &str) -> Result<String, SchemaError> {
    let s = value.and_then(Value::as_str).ok_or_else(|| {
        SchemaError::validation(path, "must be a hex color such as #336699 or #336699cc")
    })?;
    if !is_valid_color(s) {
        return Err(SchemaError::validation(
            path,
            "must be a hex color such as #336699 or #336699cc",
        ));
    }
    Ok(s.to_string())
}

pub fn require_font_source(value: Option<&Value>, path: &str) -> Result<String, SchemaError> {
    let source = require_string(value, path, 512)?;
    if !is_valid_font_source(&source) {
        return Err(SchemaError::validation(
            path,
            "must be empty or a safe local font URL under /api/media or /api/fonts",
        ));
    }
    Ok(source)
}

/// Validate and normalize a paint (solid hex color or linear/radial/conic gradient).
/// Mirrors `engine/paintValidation.js normalizeFill`.
pub fn normalize_paint_value(value: &Value, path: &str) -> Result<Value, SchemaError> {
    if let Some(s) = value.as_str() {
        require_color(Some(value), path)?;
        return Ok(Value::String(s.to_string()));
    }
    let obj = require_object(value, path)?;
    let kind = obj.get("type").and_then(Value::as_str).ok_or_else(|| {
        SchemaError::validation(format!("{path}.type"), "must be linear, radial, or conic")
    })?;
    if !matches!(kind, "linear" | "radial" | "conic") {
        return Err(SchemaError::validation(
            format!("{path}.type"),
            "must be linear, radial, or conic",
        ));
    }
    let angle = if matches!(kind, "radial" | "conic") && !obj.contains_key("angle") {
        0.0
    } else {
        require_number(
            obj.get("angle"),
            &format!("{path}.angle"),
            -36_000.0,
            36_000.0,
        )?
    };
    let raw_stops = require_array(
        obj.get("stops").unwrap_or(&Value::Null),
        &format!("{path}.stops"),
        MAX_GRADIENT_STOPS,
    )?;
    if raw_stops.len() < 2 {
        return Err(SchemaError::validation(
            format!("{path}.stops"),
            "must contain at least two color stops",
        ));
    }
    let mut prior_offset = -1.0_f64;
    let mut stop_ids = HashSet::new();
    let mut normalized_stops = Vec::with_capacity(raw_stops.len());
    for (index, stop_val) in raw_stops.iter().enumerate() {
        let stop_path = format!("{path}.stops[{index}]");
        let stop_obj = require_object(stop_val, &stop_path)?;
        if let Some(id_val) = stop_obj.get("id") {
            let id = require_string(Some(id_val), &format!("{stop_path}.id"), 256)?;
            if id.is_empty() || !stop_ids.insert(id) {
                return Err(SchemaError::validation(
                    format!("{stop_path}.id"),
                    "must be a unique non-empty stop identity",
                ));
            }
        }
        let offset = require_number(
            stop_obj.get("offset"),
            &format!("{stop_path}.offset"),
            0.0,
            1.0,
        )?;
        if offset < prior_offset {
            return Err(SchemaError::validation(
                format!("{stop_path}.offset"),
                "stops must be ordered by offset",
            ));
        }
        prior_offset = offset;
        let color = require_color(stop_obj.get("color"), &format!("{stop_path}.color"))?;
        let mut out_stop = stop_obj.clone();
        out_stop.insert("offset".to_string(), serde_json::json!(offset));
        out_stop.insert("color".to_string(), Value::String(color));
        normalized_stops.push(Value::Object(out_stop));
    }

    let mut out = obj.clone();
    out.insert("type".to_string(), Value::String(kind.to_string()));
    out.insert("angle".to_string(), serde_json::json!(angle));
    out.insert("stops".to_string(), Value::Array(normalized_stops));
    Ok(Value::Object(out))
}
