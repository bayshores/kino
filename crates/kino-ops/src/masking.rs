//! Mask creation, mask removal, and mask field validation (`engine/masking.js`).

use std::collections::{HashMap, HashSet};

use kino_schema::{Document, Layer, LayerType};
use kino_text::FontRegistry;
use serde_json::Map;
use serde_json::Value;

use crate::OpsError;
use crate::grouping::{check_masks, group_layers, mask_of_group, mask_targets, ungroup_layers};

fn label(layer: &Layer) -> String {
    let name = if layer.name.is_empty() {
        &layer.id
    } else {
        &layer.name
    };
    format!("\u{201C}{name}\u{201D}")
}

/// True when the layer is a mask group (`engine/masking.js isMaskGroup`).
pub fn is_mask_group(layer: &Layer) -> bool {
    layer.layer_type == LayerType::Group && layer.is_mask_group
}

/// Result of `create_mask`.
#[derive(Debug, Clone)]
pub struct CreateMaskResult {
    pub layers: Vec<Layer>,
    pub group_id: String,
    pub mask_id: String,
}

/// Wrap the selected layers into a new mask group without moving them (`engine/masking.js`).
pub fn create_mask(
    document: &Document,
    scene_id: &str,
    layer_ids: &[String],
    mask_layer_id: Option<&str>,
    name: Option<&str>,
    group_id: Option<&str>,
    fonts: Option<&FontRegistry>,
) -> Result<CreateMaskResult, OpsError> {
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;
    let unique: HashSet<&str> = layer_ids.iter().map(String::as_str).collect();
    if unique.len() < 2 {
        return Err(OpsError::Operation(
            "Can't create a mask: select at least two layers. The bottom one becomes the mask."
                .to_string(),
        ));
    }
    if let Some(mid) = mask_layer_id
        && !unique.contains(mid)
    {
        return Err(OpsError::Operation(format!(
            "Can't create a mask: the mask {mid} must be one of the selected layers."
        )));
    }

    let grouped = group_layers(
        document,
        scene_id,
        layer_ids,
        Some(name.unwrap_or("Mask group")),
        group_id,
        fonts,
    )
    .map_err(|e| {
        let msg = e.to_string();
        let replaced = msg
            .strip_prefix("operation error: Can't group:")
            .map(|rest| format!("Can't create a mask:{rest}"))
            .or_else(|| {
                msg.strip_prefix("Can't group:")
                    .map(|rest| format!("Can't create a mask:{rest}"))
            })
            .unwrap_or(msg);
        OpsError::Operation(replaced)
    })?;

    let gid = grouped.group_id;
    let children: Vec<&Layer> = grouped
        .layers
        .iter()
        .filter(|l| l.parent_id.as_deref() == Some(gid.as_str()))
        .collect();
    if children.len() < 2 {
        return Err(OpsError::Operation(
            "Can't create a mask: select at least two layers that are not inside each other. The bottom one becomes the mask."
                .to_string(),
        ));
    }

    let mask: &Layer = if let Some(mid) = mask_layer_id {
        match children.iter().copied().find(|l| l.id == mid) {
            Some(m) => m,
            None => {
                let inside = scene
                    .layers
                    .iter()
                    .find(|l| l.id == mid)
                    .map(label)
                    .unwrap_or_else(|| format!("\u{201C}{mid}\u{201D}"));
                return Err(OpsError::Operation(format!(
                    "Can't create a mask: {inside} is inside another selected layer, so it can't be the mask."
                )));
            }
        }
    } else {
        children
            .iter()
            .copied()
            .find(|l| l.layer_type != LayerType::Audio)
            .ok_or_else(|| {
                OpsError::Operation(
                    "Can't create a mask: an audio layer has no shape to mask with.".to_string(),
                )
            })?
    };

    if mask.layer_type == LayerType::Audio {
        return Err(OpsError::Operation(format!(
            "Can't create a mask: {} is an audio layer and has no shape to mask with.",
            label(mask)
        )));
    }

    let mask_id = mask.id.clone();
    let mut mask_copy = mask.clone();
    mask_copy.is_mask = true;

    let mut layers = Vec::with_capacity(grouped.layers.len());
    for layer in &grouped.layers {
        if layer.id == mask_id {
            continue;
        }
        if layer.id == gid {
            let mut group_copy = layer.clone();
            group_copy.is_mask_group = true;
            layers.push(group_copy);
            layers.push(mask_copy.clone());
        } else {
            layers.push(layer.clone());
        }
    }

    let mut before = mask_targets(&scene.layers);
    before.remove(&mask_id);
    check_masks(
        &before,
        &mask_targets(&layers),
        &scene.layers,
        "create a mask",
        "Choose a different mask layer.",
    )?;

    Ok(CreateMaskResult {
        layers,
        group_id: gid,
        mask_id,
    })
}

fn depth_of(layers: &[Layer], id: &str) -> usize {
    let by_id: HashMap<&str, &Layer> = layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let mut visited = HashSet::new();
    visited.insert(id);
    let mut depth = 0usize;
    let mut current = by_id.get(id).and_then(|l| l.parent_id.as_deref());
    while let Some(pid) = current {
        if !visited.insert(pid) {
            break;
        }
        let Some(parent) = by_id.get(pid) else {
            break;
        };
        depth += 1;
        current = parent.parent_id.as_deref();
    }
    depth
}

fn turn_off_mask(layers: &[Layer], group_id: &str) -> Vec<Layer> {
    let mask_id =
        mask_of_group(layers.iter().find(|l| l.id == group_id), layers).map(|m| m.id.clone());
    layers
        .iter()
        .map(|layer| {
            let mut copy = layer.clone();
            if layer.id == group_id {
                copy.is_mask_group = false;
            }
            if mask_id.as_deref() == Some(layer.id.as_str()) {
                copy.is_mask = false;
            }
            copy
        })
        .collect()
}

/// Result of `remove_masks`.
#[derive(Debug, Clone)]
pub struct RemoveMasksResult {
    pub layers: Vec<Layer>,
    pub child_ids: Vec<String>,
    pub kept_group_ids: Vec<String>,
    pub notice: String,
}

/// Remove the masks of one or more mask groups (`engine/masking.js removeMasks`).
pub fn remove_masks(
    document: &Document,
    scene_id: &str,
    group_ids: &[String],
    fonts: Option<&FontRegistry>,
) -> Result<RemoveMasksResult, OpsError> {
    let scene = document
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| OpsError::Operation(format!("Scene {scene_id} was not found.")))?;
    if group_ids.is_empty() {
        return Err(OpsError::Operation(
            "Can't remove a mask: select a mask group.".to_string(),
        ));
    }
    for gid in group_ids {
        let Some(layer) = scene.layers.iter().find(|l| &l.id == gid) else {
            return Err(OpsError::Operation(format!("Layer {gid} was not found.")));
        };
        if !is_mask_group(layer) {
            return Err(OpsError::Operation(format!(
                "Can't remove a mask: {} is not a mask group.",
                label(layer)
            )));
        }
    }

    let mut ordered: Vec<String> = Vec::new();
    let mut seen = HashSet::new();
    for gid in group_ids {
        if seen.insert(gid.clone()) {
            ordered.push(gid.clone());
        }
    }
    ordered.sort_by_key(|gid| depth_of(&scene.layers, gid));

    let mut layers = scene.layers.clone();
    let mut child_ids = Vec::new();
    let mut kept_group_ids = Vec::new();
    let mut reasons = Vec::new();

    for gid in &ordered {
        let mut temp_doc = document.clone();
        if let Some(s) = temp_doc.scenes.iter_mut().find(|s| s.id == scene_id) {
            s.layers = layers.clone();
        }
        match ungroup_layers(&temp_doc, scene_id, std::slice::from_ref(gid), fonts) {
            Ok(res) => {
                layers = res.layers;
                child_ids.extend(res.child_ids);
            }
            Err(err) => {
                layers = turn_off_mask(&layers, gid);
                kept_group_ids.push(gid.clone());
                reasons.push(err.to_string());
            }
        }
    }

    let remaining: HashSet<&str> = layers.iter().map(|l| l.id.as_str()).collect();
    child_ids.retain(|id| remaining.contains(id.as_str()));

    let names: Vec<String> = kept_group_ids
        .iter()
        .filter_map(|id| layers.iter().find(|l| &l.id == id).map(label))
        .collect();
    let notice = if names.is_empty() {
        String::new()
    } else if names.len() == 1 {
        format!(
            "Removed the mask. {} stays a group. {}",
            names[0], reasons[0]
        )
    } else {
        let mut uniq_reasons = Vec::new();
        for r in &reasons {
            if !uniq_reasons.contains(r) {
                uniq_reasons.push(r.clone());
            }
        }
        format!(
            "Removed the masks. {} stay groups. {}",
            names.join(", "),
            uniq_reasons.join(" ")
        )
    };

    Ok(RemoveMasksResult {
        layers,
        child_ids,
        kept_group_ids,
        notice,
    })
}

/// Validate `maskInvert` and `maskMode` properties (`operations.js validateMaskFields`).
pub fn validate_mask_fields(
    layers: &[&Layer],
    properties: Option<&Map<String, Value>>,
    operation: &str,
) -> Result<(), OpsError> {
    let Some(props) = properties else {
        return Ok(());
    };
    let keys: Vec<&str> = ["maskInvert", "maskMode"]
        .into_iter()
        .filter(|k| props.get(*k).is_some_and(|v| !v.is_null()))
        .collect();
    if keys.is_empty() {
        return Ok(());
    }
    let prop_is_mask = props.get("isMask").and_then(Value::as_bool);
    let prop_is_mask_group = props.get("isMaskGroup").and_then(Value::as_bool);
    for layer in layers {
        let is_m = prop_is_mask.unwrap_or(layer.is_mask);
        let is_mg = prop_is_mask_group.unwrap_or(layer.is_mask_group);
        if !is_m && !is_mg {
            let name = if layer.name.is_empty() {
                &layer.id
            } else {
                &layer.name
            };
            return Err(OpsError::Operation(format!(
                "{operation} {} only change a mask layer or a mask group; {name} is neither. Make one with create_mask, then set it on the mask group.",
                keys.join(" and ")
            )));
        }
    }
    Ok(())
}
