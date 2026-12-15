//! Reusable `.kinopiece` v1 file schema (`engine/piece.js`).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::SchemaError;
use crate::limits::{PIECE_DESCRIPTION_MAX, PIECE_FORMAT, PIECE_NAME_MAX, PIECE_VERSION};

/// Whether a piece contains selected layers or a whole scene.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PieceKind {
    Layers,
    Scene,
}

/// Canvas dimensions recorded with a piece.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct PieceCanvas {
    pub width: f64,
    pub height: f64,
}

/// Media or font dependency bundled with a piece.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PieceMedia {
    pub id: String,
    pub name: String,
    #[serde(rename = "type")]
    pub media_type: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mime: Option<String>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Persisted `.kinopiece` v1 envelope.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Piece {
    pub format: String,
    pub version: u32,
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub kind: PieceKind,
    pub envelope: Value,
    pub canvas: PieceCanvas,
    #[serde(default)]
    pub length: f64,
    #[serde(default)]
    pub layer_names: Vec<String>,
    #[serde(default)]
    pub layer_count: usize,
    #[serde(default)]
    pub media: Vec<PieceMedia>,
    #[serde(flatten)]
    pub extra: BTreeMap<String, Value>,
}

/// Validate a parsed JSON value as a `.kinopiece` v1 document (`engine/piece.js checkPiece`).
pub fn parse_piece_value(value: &Value) -> Result<Piece, SchemaError> {
    let obj = value.as_object().ok_or_else(|| {
        SchemaError::validation(
            "piece",
            "This is not a kino piece file: piece.json does not say kino.piece.",
        )
    })?;

    if obj.get("format").and_then(Value::as_str) != Some(PIECE_FORMAT) {
        return Err(SchemaError::validation(
            "piece.format",
            "This is not a kino piece file: piece.json does not say kino.piece.",
        ));
    }

    let version = obj.get("version").and_then(Value::as_u64);
    if version != Some(u64::from(PIECE_VERSION)) {
        return Err(SchemaError::validation(
            "piece.version",
            format!(
                "This piece file is version {version:?}; this kino reads version {PIECE_VERSION}."
            ),
        ));
    }

    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .map(str::trim)
        .unwrap_or("");
    if name.is_empty() || name.len() > PIECE_NAME_MAX {
        return Err(SchemaError::validation(
            "piece.name",
            format!("The piece's name must be 1 to {PIECE_NAME_MAX} characters."),
        ));
    }

    let kind = obj.get("kind").and_then(Value::as_str);
    if !matches!(kind, Some("layers" | "scene")) {
        return Err(SchemaError::validation(
            "piece.kind",
            "The piece's kind must be \"layers\" or \"scene\".",
        ));
    }

    let envelope = obj
        .get("envelope")
        .and_then(Value::as_object)
        .ok_or_else(|| {
            SchemaError::validation(
                "piece.envelope",
                "The piece holds no kino clipboard data of its kind.",
            )
        })?;
    if envelope.get("format").and_then(Value::as_str) != Some("kino.clipboard")
        || envelope.get("kind").and_then(Value::as_str) != kind
    {
        return Err(SchemaError::validation(
            "piece.envelope",
            "The piece holds no kino clipboard data of its kind.",
        ));
    }

    let mut normalized = value.clone();
    if let Some(map) = normalized.as_object_mut() {
        map.insert("name".to_string(), Value::String(name.to_string()));
        let desc = map
            .get("description")
            .and_then(Value::as_str)
            .unwrap_or("")
            .chars()
            .take(PIECE_DESCRIPTION_MAX)
            .collect::<String>();
        map.insert("description".to_string(), Value::String(desc));
        let valid_canvas = map
            .get("canvas")
            .and_then(Value::as_object)
            .is_some_and(|c| {
                c.get("width")
                    .and_then(Value::as_f64)
                    .is_some_and(f64::is_finite)
                    && c.get("height")
                        .and_then(Value::as_f64)
                        .is_some_and(f64::is_finite)
            });
        if !valid_canvas {
            map.insert(
                "canvas".to_string(),
                serde_json::json!({ "width": 1920.0, "height": 1080.0 }),
            );
        }
    }

    Ok(serde_json::from_value(normalized)?)
}
