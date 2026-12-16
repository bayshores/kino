//! Edit ops that read the document before they know what to change: `set_font`, `variants`
//! and `pick_variant`. Each turns into plain engine ops (`update_layer`, `add_scene`,
//! `update_scene`, `add_layer`) that `kino_ops::apply_operations` applies.
//! Port of `set_font` in `backend/agent/service-edit.mjs` and of `variants` and `pick_variant`
//! in `backend/agent/blocks.mjs`.

use kino_blocks::{CompositionInput, LOOK_NAMES};
use kino_schema::{Document, Layer, LayerType, Scene};
use kino_text::{FontRegistry, FontStyle};
use serde_json::{Value, json};

use crate::blocks_bridge::compose_keeping_input;
use crate::refs::closest;

/// The ops this module expands.
pub const DOC_OP_TYPES: &[&str] = &["set_font", "variants", "pick_variant"];

pub fn is_doc_op(op_type: &str) -> bool {
    DOC_OP_TYPES.contains(&op_type)
}

/// Engine ops and the notes for the receipt.
#[derive(Debug, Clone, Default)]
pub struct DocExpansion {
    pub operations: Vec<Value>,
    pub notes: Vec<String>,
}

/// Expand one `set_font`, `variants` or `pick_variant` op against the document as it is now.
/// `fonts` is only read for `set_font`.
pub fn expand_doc_op(
    doc: &Document,
    op: &Value,
    fonts: Option<&FontRegistry>,
) -> Result<DocExpansion, String> {
    match op.get("type").and_then(Value::as_str).unwrap_or("") {
        "set_font" => set_font(doc, op, fonts),
        "variants" => variants(doc, op),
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
    if faces.is_empty() {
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
                "set_font: {family} has no weight {want}; used the nearest, {near}."
            ));
            set_weight = Some(near);
        }
    }

    for id in &ids {
        let Some(layer) = find_layer(doc, id) else {
            // A layer made earlier in the same edit is not in the document yet; set it anyway.
            operations.push(font_op(doc, id, family, set_weight, style));
            continue;
        };
        if layer.layer_type != LayerType::Text {
            skipped.push(label_of(&layer.name, id));
            continue;
        }
        operations.push(font_op(doc, id, family, set_weight, style));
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

// ---- variants ----

const MAX_LAYOUTS: usize = 5;
const MAX_LOOKS: usize = 4;

/// `variants {scene, vary?, count?, formats?}`: compose the scene again, once per option, into
/// new scenes beside it. Only a scene made by `compose` has the input to vary.
fn variants(doc: &Document, op: &Value) -> Result<DocExpansion, String> {
    let source = find_scene(doc, op)?;
    if let Some(v) = &source.variant
        && v.of != source.id
    {
        return Err(format!(
            "{} is a variant of {}; make variants of {}.",
            label_of(&source.name, &source.id),
            v.of,
            v.of
        ));
    }
    let vary = op
        .get("vary")
        .and_then(Value::as_str)
        .unwrap_or("layout")
        .trim()
        .to_ascii_lowercase();
    if vary == "timing" || vary == "deck" {
        return Err(format!(
            "variants with vary:\"{vary}\" is not in this app yet. Use vary:\"layout\" (other seeds), \"look\" or \"format\"."
        ));
    }
    if !["layout", "look", "format"].contains(&vary.as_str()) {
        let choices: Vec<String> = ["layout", "look", "format"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        return Err(format!(
            "variants vary \"{vary}\" is not a choice. Did you mean {}?",
            closest(&vary, &choices, 2).join(", ")
        ));
    }
    let base: CompositionInput = source
        .composition
        .as_ref()
        .and_then(|c| c.get("input"))
        .cloned()
        .and_then(|v| serde_json::from_value(v).ok())
        .ok_or_else(|| {
            format!(
                "{} was not made by compose (or before kino kept the compose input), so there is nothing to vary. Run compose on a scene to make it.",
                label_of(&source.name, &source.id)
            )
        })?;
    let base_seed = base.seed.unwrap_or(1);
    let current_look = source
        .composition
        .as_ref()
        .and_then(|c| c.get("look"))
        .and_then(Value::as_str)
        .map(String::from)
        .or_else(|| base.look.clone());
    let count = op
        .get("count")
        .and_then(Value::as_u64)
        .map(|n| n as usize)
        .filter(|n| *n >= 1);

    // (label, input) for each new scene. Every one gets its own seed, so layer ids stay unique.
    let mut plans: Vec<(String, CompositionInput)> = Vec::new();
    match vary.as_str() {
        "layout" => {
            for i in 1..=count.unwrap_or(3).min(MAX_LAYOUTS) {
                let mut input = base.clone();
                input.seed = Some(base_seed.wrapping_add(7 * i as u32));
                plans.push((format!("Layout {}", letter(i)), input));
            }
        }
        "look" => {
            let others: Vec<&str> = LOOK_NAMES
                .iter()
                .copied()
                .filter(|l| Some(*l) != current_look.as_deref())
                .collect();
            for (i, look) in others
                .iter()
                .take(count.unwrap_or(3).min(MAX_LOOKS))
                .enumerate()
            {
                let mut input = base.clone();
                input.look = Some((*look).to_string());
                input.seed = Some(base_seed.wrapping_add(7 * (i as u32 + 1)));
                plans.push(((*look).to_string(), input));
            }
        }
        _ => {
            let formats: Vec<String> = match op.get("formats").and_then(Value::as_array) {
                Some(list) => list
                    .iter()
                    .filter_map(Value::as_str)
                    .map(String::from)
                    .collect(),
                None => vec!["9:16".into(), "1:1".into(), "4:5".into()],
            };
            if formats.is_empty() {
                return Err(
                    "variants formats is empty. Pass formats such as [\"9:16\",\"1:1\"].".into(),
                );
            }
            for (i, format) in formats.iter().enumerate() {
                let mut input = base.clone();
                input.format = Some(format.clone());
                input.seed = Some(base_seed.wrapping_add(7 * (i as u32 + 1)));
                plans.push((format.clone(), input));
            }
        }
    }

    let set_id = next_set_id(doc, &source.id);
    let mut operations = vec![json!({
        "type": "update_scene",
        "sceneId": source.id,
        "properties": { "variant": {
            "of": source.id, "set": set_id, "label": "Original", "vary": vary,
        }},
    })];
    let mut made = Vec::new();
    for (i, (label, mut input)) in plans.into_iter().enumerate() {
        let new_id = unique_scene_id(doc, &source.id, i + 1, &made);
        let name = format!("{} \u{b7} {label}", label_of(&source.name, &source.id));
        input.scene_id = Some(new_id.clone());
        input.name = Some(name.clone());
        let composed = compose_keeping_input(&input)
            .map_err(|e| format!("variant \"{label}\" could not be composed: {e}"))?;
        operations.push(json!({
            "type": "add_scene",
            "properties": {
                "id": new_id,
                "name": name,
                "variant": { "of": source.id, "set": set_id, "label": label, "vary": vary },
            },
        }));
        operations.extend(composed.operations);
        made.push((new_id, label));
    }
    let list: Vec<String> = made.iter().map(|(id, l)| format!("{id} ({l})")).collect();
    let first = made.first().map(|(id, _)| id.clone()).unwrap_or_default();
    Ok(DocExpansion {
        operations,
        notes: vec![format!(
            "variants {set_id}: {}. look {{mode:\"variants\", scene:\"{first}\"}} shows them beside the original; pick_variant {{scene}} marks the one to keep.",
            list.join(", ")
        )],
    })
}

fn letter(i: usize) -> char {
    // 1 -> B, 2 -> C: A is the original.
    (b'A' + i as u8) as char
}

fn next_set_id(doc: &Document, source_id: &str) -> String {
    let taken = |id: &str| {
        doc.scenes
            .iter()
            .any(|s| s.variant.as_ref().is_some_and(|v| v.set == id))
    };
    let mut n = 1;
    while taken(&format!("{source_id}-set{n}")) {
        n += 1;
    }
    format!("{source_id}-set{n}")
}

fn unique_scene_id(
    doc: &Document,
    source_id: &str,
    start: usize,
    made: &[(String, String)],
) -> String {
    let mut n = start;
    loop {
        let id = format!("{source_id}-v{n}");
        if !doc.scenes.iter().any(|s| s.id == id) && !made.iter().any(|(m, _)| *m == id) {
            return id;
        }
        n += 1;
    }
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
