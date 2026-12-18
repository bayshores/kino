//! Edit ops that read the document before they know what to change: `set_font` and
//! `pick_variant`. Each turns into plain engine ops that `kino_ops::apply_operations` applies.
//! Port of `set_font` in `backend/agent/service-edit.mjs` and of `pick_variant` in
//! `backend/agent/blocks.mjs`.

use kino_schema::{Document, Layer, LayerType, Scene};
use kino_text::{FontRegistry, FontStyle};
use serde_json::{Value, json};

/// The ops this module expands.
pub const DOC_OP_TYPES: &[&str] = &["set_font", "pick_variant"];

pub fn is_doc_op(op_type: &str) -> bool {
    DOC_OP_TYPES.contains(&op_type)
}

/// Engine ops and the notes for the receipt.
#[derive(Debug, Clone, Default)]
pub struct DocExpansion {
    pub operations: Vec<Value>,
    pub notes: Vec<String>,
}

/// Expand one `set_font` or `pick_variant` op against the document as it is now.
/// `fonts` is only read for `set_font`.
pub fn expand_doc_op(
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<DocExpansion, String> {
    match op.get("type").and_then(Value::as_str).unwrap_or("") {
        "set_font" => set_font(doc, op, fonts),
        "pick_variant" => pick_variant(doc, op),
        other => Err(format!("Unsupported operation \"{other}\".")),
    }
}

fn find_layer<'a>(doc: &'a Document, id: &str) -> Option<&'a Layer> {
    doc.scenes
        .iter()
        .flat_map(|s| s.layers.iter())
        .find(|l| l.id == id)
}

fn find_scene<'a>(doc: &'a Document, op: &Value) -> Result<&'a Scene, String> {
    let id = op
        .get("sceneId")
        .and_then(Value::as_str)
        .ok_or_else(|| "This op needs a scene.".to_string())?;
    doc.scenes
        .iter()
        .find(|s| s.id == id)
        .ok_or_else(|| format!("Scene {id} was not found."))
}

fn label_of(name: &str, id: &str) -> String {
    if name.is_empty() {
        id.to_string()
    } else {
        name.to_string()
    }
}

// ---- set_font ----

fn set_font(
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<DocExpansion, String> {
    let family = op
        .get("family")
        .or_else(|| op.get("fontFamily"))
        .or_else(|| op.get("font"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|f| !f.is_empty())
        .ok_or_else(|| {
            "set_font needs a family, such as {\"op\":\"set_font\",\"layers\":[\"headline\"],\"family\":\"Montserrat\",\"weight\":700}.".to_string()
        })?;
    let ids: Vec<String> = match op.get("layerIds").and_then(Value::as_array) {
        Some(list) => list
            .iter()
            .filter_map(Value::as_str)
            .map(String::from)
            .collect(),
        None => op
            .get("layerId")
            .and_then(Value::as_str)
            .map(|id| vec![id.to_string()])
            .unwrap_or_default(),
    };
    if ids.is_empty() {
        return Err(
            "set_font needs layers: the text layers to change, such as \"layers\":[\"headline\"]."
                .to_string(),
        );
    }
    let style = match op.get("style").and_then(Value::as_str) {
        None => None,
        Some(s) if s.eq_ignore_ascii_case("normal") => Some(FontStyle::Normal),
        Some(s) if s.eq_ignore_ascii_case("italic") => Some(FontStyle::Italic),
        Some(other) => {
            return Err(format!(
                "set_font style \"{other}\" is not a style. Use \"normal\" or \"italic\"."
            ));
        }
    };
    let weight = match op.get("weight") {
        None | Some(Value::Null) => None,
        Some(v) => match v.as_f64() {
            Some(w) if (1.0..=1000.0).contains(&w) => Some(w),
            _ => {
                return Err(format!(
                    "set_font weight {v} is not a number from 1 to 1000. Use 400 for regular, 700 for bold."
                ));
            }
        },
    };

    let mut notes = Vec::new();
    let mut skipped = Vec::new();
    let mut operations = Vec::new();
    // The faces kino has for this family (bundled fonts, and those the project's layers use).
    let faces: Vec<(f64, FontStyle)> = fonts
        .map(|reg| {
            reg.entries()
                .iter()
                .filter(|e| {
                    std::iter::once(&e.family)
                        .chain(&e.aliases)
                        .any(|name| name.eq_ignore_ascii_case(family))
                })
                .map(|e| (e.weight, e.style))
                .collect()
        })
        .unwrap_or_default();
    let wanted_style = style.unwrap_or(FontStyle::Normal);
    let mut set_weight = weight;
    // The faces of kino's font catalog fetched before this ran (`crate::font_catalog`), each
    // layer's, with the receipt's weight notes.
    let catalog = op.get("catalogFaces").and_then(Value::as_object);
    if catalog.is_some() {
        notes.extend(
            op.get("catalogNotes")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .map(str::to_string),
        );
    } else if faces.is_empty() {
        if fonts.is_some() {
            notes.push(format!(
                "set_font: \"{family}\" is not one of the bundled fonts (Inter, Montserrat, Noto Serif) and no layer in this project uses it yet, so kino cannot confirm it is installed. If it was not imported, text draws in the default font."
            ));
        }
    } else if let Some(want) = weight {
        let mut same_style: Vec<f64> = faces
            .iter()
            .filter(|(_, s)| *s == wanted_style)
            .map(|(w, _)| *w)
            .collect();
        if same_style.is_empty() {
            same_style = faces.iter().map(|(w, _)| *w).collect();
        }
        if let Some(near) = same_style.iter().copied().min_by(|a, b| {
            (a - want)
                .abs()
                .partial_cmp(&(b - want).abs())
                .unwrap_or(std::cmp::Ordering::Equal)
        }) && (near - want).abs() > f64::EPSILON
        {
            notes.push(format!(
                "set_font: {family} has no weight {want}: set {near}, its nearest"
            ));
            set_weight = Some(near);
        }
    }

    let face_of = |id: &str| -> (Option<f64>, Option<FontStyle>, Option<&str>) {
        match catalog.and_then(|faces| faces.get(id)) {
            Some(face) => (
                face["fontWeight"].as_f64(),
                Some(if face["fontStyle"] == "italic" {
                    FontStyle::Italic
                } else {
                    FontStyle::Normal
                }),
                face["fontSource"].as_str(),
            ),
            None => (set_weight, style, None),
        }
    };
    // A face that lacks some of a layer's characters draws only those in another font: the
    // layer's textStyleRanges (`crate::font_help`).
    let with_ranges = |mut operation: Value, id: &str| {
        if let Some(ranges) = op.get("catalogRanges").and_then(|r| r.get(id)) {
            operation["properties"]["textStyleRanges"] = ranges.clone();
        }
        operation
    };
    for id in &ids {
        let (weight, style, source) = face_of(id);
        let Some(layer) = find_layer(doc, id) else {
            // A layer made earlier in the same edit is not in the document yet; set it anyway.
            operations.push(font_op(doc, id, family, weight, style, source));
            continue;
        };
        if layer.layer_type != LayerType::Text {
            skipped.push(label_of(&layer.name, id));
            continue;
        }
        operations.push(with_ranges(
            font_op(doc, id, family, weight, style, source),
            id,
        ));
    }
    if operations.is_empty() {
        let (noun, verb) = if skipped.len() == 1 {
            ("layer", "is not")
        } else {
            ("layers", "are not")
        };
        return Err(format!(
            "set_font sets the font of text layers, and {} {verb} text ({noun}).",
            skipped.join(", ")
        ));
    }
    if !skipped.is_empty() {
        notes.push(format!(
            "set_font skipped {}: not text.",
            skipped.join(", ")
        ));
    }
    Ok(DocExpansion { operations, notes })
}

fn font_op(
    doc: &Document,
    layer_id: &str,
    family: &str,
    weight: Option<f64>,
    style: Option<FontStyle>,
    source: Option<&str>,
) -> Value {
    let scene_id = doc
        .scenes
        .iter()
        .find(|s| s.layers.iter().any(|l| l.id == layer_id))
        .map(|s| s.id.clone())
        .or_else(|| doc.scenes.first().map(|s| s.id.clone()))
        .unwrap_or_default();
    let mut props = serde_json::Map::new();
    props.insert("fontFamily".to_string(), json!(family));
    if let Some(source) = source {
        props.insert("fontSource".to_string(), json!(source));
    }
    if let Some(w) = weight {
        props.insert("fontWeight".to_string(), json!(w));
    }
    if let Some(s) = style {
        props.insert(
            "fontStyle".to_string(),
            json!(if s == FontStyle::Italic {
                "italic"
            } else {
                "normal"
            }),
        );
    }
    json!({
        "type": "update_layer",
        "sceneId": scene_id,
        "layerId": layer_id,
        "properties": Value::Object(props),
    })
}

// ---- pick_variant ----

fn pick_variant(doc: &Document, op: &Value) -> Result<DocExpansion, String> {
    let scene = find_scene(doc, op)?;
    let Some(chosen) = &scene.variant else {
        return Err(format!(
            "{} is not a variant. variants {{scene}} makes some.",
            scene.id
        ));
    };
    let mut operations = Vec::new();
    let mut others = Vec::new();
    for other in &doc.scenes {
        let Some(variant) = &other.variant else {
            continue;
        };
        if variant.set != chosen.set {
            continue;
        }
        let mut next = variant.clone();
        if other.id == scene.id {
            next.picked = Some(true);
        } else {
            next.picked = None;
            others.push(other.id.clone());
        }
        if &next == variant {
            continue;
        }
        operations.push(json!({
            "type": "update_scene",
            "sceneId": other.id,
            "properties": { "variant": next },
        }));
    }
    let tail = if others.is_empty() {
        String::new()
    } else {
        format!(
            " The others stay: {}; delete_scene removes one.",
            others.join(", ")
        )
    };
    // Nothing to change when it was already the pick: still a valid call, so say so.
    if operations.is_empty() {
        return Ok(DocExpansion {
            operations,
            notes: vec![format!(
                "{} ({}) was already the pick.{tail}",
                scene.id, chosen.label
            )],
        });
    }
    Ok(DocExpansion {
        operations,
        notes: vec![format!("picked {} ({}).{tail}", scene.id, chosen.label)],
    })
}
