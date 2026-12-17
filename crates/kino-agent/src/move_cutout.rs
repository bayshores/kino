//! A move field that takes a subject cut-out (`cutout: {of, auto, own}` in the move's sheet:
//! backdrop-flash, energy-aura, impact-silhouette, word-panel, freeze-word). Given a plain video
//! or image layer, or left out when `auto`, the edit makes that cut-out right before the move (a
//! cut_out op, so it shares the edit's one-at-a-time run and the kept result), or reuses one: a
//! subject cut-out of the same layer made earlier in this edit or already in the project. The
//! move's receipt names the layer it made (`cutoutMade`). Port of `translate.mjs moveCutouts`.

use std::collections::HashMap;

use kino_blocks::scene::moves::sheet_named;
use kino_schema::{Document, Layer};
use serde_json::{Map, Value, json};

use crate::refs::RefResolver;

/// A cut_out of this edit so far, so a move reuses it instead of cutting the same clip twice.
pub struct EditCutout {
    layer: String,
    cutout: String,
    output: String,
    for_move: Option<String>,
}

/// What this edit knows so far: its cut_outs and the type of each layer it adds.
#[derive(Default)]
pub struct EditCutouts {
    cuts: Vec<EditCutout>,
    types: HashMap<String, String>,
}

impl EditCutouts {
    /// An add_layer of this edit: a clip or picture it adds can be cut out by a later move.
    pub fn added(&mut self, id: &str, layer_type: &str) {
        if !id.is_empty() {
            self.types.insert(id.to_string(), layer_type.to_string());
        }
    }

    /// A prepared cut_out op of this edit.
    pub fn cut(&mut self, op: &Map<String, Value>) {
        let text = |key: &str| op.get(key).and_then(Value::as_str).map(str::to_string);
        let (Some(layer), Some(cutout)) = (text("layerId"), text("cutoutId")) else {
            return;
        };
        if let Some(kind) = self.types.get(&layer).cloned() {
            self.types.insert(cutout.clone(), kind);
        }
        self.cuts.push(EditCutout {
            layer,
            cutout,
            output: text("output").unwrap_or_else(|| "subject".into()),
            for_move: text("forMove"),
        });
    }

    fn layer_type(&self, doc: &Document, id: &str) -> Option<String> {
        self.types
            .get(id)
            .cloned()
            .or_else(|| find(doc, id).map(|layer| layer.layer_type.as_str().to_string()))
    }
}

fn find<'a>(doc: &'a Document, id: &str) -> Option<&'a Layer> {
    doc.scenes
        .iter()
        .flat_map(|scene| &scene.layers)
        .find(|layer| layer.id == id)
}

fn extra<'a>(layer: &'a Layer, key: &str) -> Option<&'a str> {
    layer.extra.get(key).and_then(Value::as_str)
}

/// A move field's key in an op: `layer` and `layers` arrive as layerId and layerIds.
fn op_key(key: &str) -> String {
    match key {
        "layer" => "layerId".into(),
        "layers" => "layerIds".into(),
        key => key.into(),
    }
}

/// Fills in the cut-out fields of a prepared move op and returns the cut_out ops to run right
/// before it (each prepared like any cut_out of the edit).
pub fn move_cutouts(
    obj: &mut Map<String, Value>,
    doc: &Document,
    resolver: &mut RefResolver,
    default_scene: &str,
    edit: &mut EditCutouts,
) -> Result<Vec<Map<String, Value>>, String> {
    if obj.contains_key("remove") {
        return Ok(Vec::new());
    }
    let name = obj.get("name").and_then(Value::as_str).unwrap_or_default();
    let Some(sheet) = sheet_named(name) else {
        return Ok(Vec::new());
    };
    let move_name = sheet.name.clone();
    let mut made = Vec::new();
    for field in &sheet.fields {
        let Some(cutout) = field.cutout.as_object() else {
            continue;
        };
        let key = op_key(&field.key);
        let of = cutout.get("of").and_then(Value::as_str).unwrap_or("layer");
        let auto = cutout.get("auto") == Some(&json!(true));
        let given = obj.get(&key).and_then(Value::as_str).map(str::to_string);
        let source = match (&given, auto) {
            (Some(source), _) => source.clone(),
            (None, true) => match obj.get(&op_key(of)).and_then(Value::as_str) {
                Some(source) => source.to_string(),
                None => continue,
            },
            (None, false) => continue,
        };
        let kind = edit.layer_type(doc, &source);
        if !matches!(kind.as_deref(), Some("video" | "image")) {
            continue;
        }
        let own = find(doc, &source);
        if own.is_some_and(|layer| extra(layer, "cutoutOf").is_some())
            || edit.cuts.iter().any(|cut| cut.cutout == source)
        {
            obj.insert(key, json!(source));
            continue;
        }
        // A cut-out another move made for itself (shown only in its own frames) is not reused by
        // a different move.
        let fits = |made_for: Option<&str>| made_for.is_none_or(|made_for| made_for == move_name);
        let subject_of = |layer: &Layer| {
            let output = extra(layer, "cutoutOutput").unwrap_or_else(|| {
                let lower = layer.name.to_lowercase();
                if lower.contains("silhouette") || lower.contains("matte") {
                    "other"
                } else {
                    "subject"
                }
            });
            extra(layer, "cutoutOf") == Some(source.as_str())
                && !layer.is_mask
                && fits(extra(layer, "cutoutFor"))
                && output == "subject"
        };
        let reused = edit
            .cuts
            .iter()
            .find(|cut| {
                cut.layer == source && cut.output == "subject" && fits(cut.for_move.as_deref())
            })
            .map(|cut| cut.cutout.clone())
            .or_else(|| {
                doc.scenes
                    .iter()
                    .flat_map(|scene| &scene.layers)
                    .find(|layer| subject_of(layer))
                    .map(|layer| layer.id.clone())
            });
        if let Some(reused) = reused {
            obj.insert(key, json!(reused));
            continue;
        }
        let mut cut = Map::new();
        cut.insert("type".into(), json!("cut_out"));
        cut.insert("layerId".into(), json!(source));
        if let Some(scene) = obj.get("sceneId") {
            cut.insert("sceneId".into(), scene.clone());
        }
        crate::reach_ops::prepare(&mut cut, resolver, default_scene)?;
        // cutout.own (backdrop-flash): the cut-out is the move's own, shown only in its frames,
        // so the copy leaves out the clip's glow, which the clip under it already draws.
        if cutout.get("own") == Some(&json!(true)) {
            cut.insert("forMove".into(), json!(move_name));
        }
        // Left out (not asked for by name): without a cut-out engine or a subject, the move goes
        // on without it.
        if given.is_none() {
            cut.insert("optional".into(), json!(true));
        }
        edit.cut(&cut);
        let cutout_id = cut["cutoutId"].clone();
        let source_name = resolver.layer_name(&source).unwrap_or(&source).to_string();
        let text = format!(
            "{} (cut_out of {source_name})",
            cut["cutoutName"].as_str().unwrap_or_default()
        );
        obj.insert(key, cutout_id.clone());
        let list = obj.entry("cutoutMade").or_insert_with(|| json!([]));
        if let Some(list) = list.as_array_mut() {
            list.push(json!({ "id": cutout_id, "text": text }));
        }
        made.push(cut);
    }
    Ok(made)
}
