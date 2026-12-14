//! Three-way document merge (`engine/documentMerge.js` and `engine/mergeOrder.js`).
//!
//! Flattens ownership separately from properties so moving an item does not lose another edit.
//! `ours` (current) wins conflicting property values; deleting an existing item wins over editing
//! it unless `preserve_changed_ours` is enabled (used for undo snapshots).

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_schema::{parse_document_value, Document};
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::OpsError;

/// Options controlling three-way document merge semantics.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MergeOptions {
    /// When true, undo snapshots cannot delete fields or entities that `ours` changed since `base`.
    pub preserve_changed_ours: bool,
}

/// Resolution chosen for a merge conflict.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ConflictResolution {
    Ours,
    Deleted,
}

/// One conflict reported by `merge_documents`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MergeConflict {
    pub path: Vec<String>,
    pub ours: Value,
    pub theirs: Value,
    #[serde(default, skip_serializing_if = "is_false")]
    pub ours_deleted: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub theirs_deleted: bool,
    pub resolution: ConflictResolution,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ids: Option<Vec<String>>,
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Result of `merge_documents`.
#[derive(Debug, Clone, PartialEq)]
pub struct MergeResult {
    pub document: Document,
    pub conflicts: Vec<MergeConflict>,
}

/// Result of merging three ID orderings (`engine/mergeOrder.js`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MergeOrderResult {
    pub ids: Vec<String>,
    pub conflict_ids: Vec<String>,
}

const ATOMIC_PROPERTIES: &[&str] = &[
    "fill",
    "stroke",
    "background",
    "shadow",
    "textStyleRanges",
    "motionPath",
    "pathBounds",
    "preset",
    "bulkVariant",
    "board",
];

fn is_atomic_property(key: Option<&str>) -> bool {
    match key {
        Some(k) => ATOMIC_PROPERTIES.contains(&k),
        None => false,
    }
}

/// Canonical deep equality matching JS `sameDocument`: JSON object keys compared order-independently,
/// numbers compared numerically (`0.0 == -0.0`, integer `1` == float `1.0`).
pub fn same_json_value(left: &Value, right: &Value) -> bool {
    match (left, right) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(a), Value::Bool(b)) => a == b,
        (Value::Number(a), Value::Number(b)) => {
            if a == b {
                return true;
            }
            match (a.as_f64(), b.as_f64()) {
                (Some(x), Some(y)) => x == y,
                _ => false,
            }
        }
        (Value::String(a), Value::String(b)) => a == b,
        (Value::Array(a), Value::Array(b)) => {
            a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| same_json_value(x, y))
        }
        (Value::Object(a), Value::Object(b)) => {
            a.len() == b.len()
                && a.iter()
                    .all(|(k, v)| b.get(k).is_some_and(|bv| same_json_value(v, bv)))
        }
        _ => false,
    }
}

/// Return side IDs that are outside a deterministic longest increasing subsequence of their base
/// positions (patience sorting, O(n log n)).
fn moved_base_ids(base_positions: &HashMap<&str, usize>, side_order: &[String]) -> HashSet<String> {
    let mut ids: Vec<&str> = Vec::new();
    let mut positions: Vec<usize> = Vec::new();
    for id in side_order {
        if let Some(&pos) = base_positions.get(id.as_str()) {
            ids.push(id.as_str());
            positions.push(pos);
        }
    }

    let mut tails: Vec<usize> = Vec::new();
    let mut tail_entries: Vec<usize> = Vec::new();
    let mut previous: Vec<isize> = vec![-1; ids.len()];

    for (index, &value) in positions.iter().enumerate() {
        let mut low = 0usize;
        let mut high = tails.len();
        while low < high {
            let middle = (low + high) / 2;
            if tails[middle] < value {
                low = middle + 1;
            } else {
                high = middle;
            }
        }
        if low > 0 {
            previous[index] = tail_entries[low - 1] as isize;
        }
        if low == tails.len() {
            tails.push(value);
            tail_entries.push(index);
        } else {
            tails[low] = value;
            tail_entries[low] = index;
        }
    }

    let mut in_sequence: HashSet<&str> = HashSet::new();
    let mut entry: isize = tail_entries.last().map(|&i| i as isize).unwrap_or(-1);
    while entry >= 0 {
        let idx = entry as usize;
        in_sequence.insert(ids[idx]);
        entry = previous[idx];
    }

    ids.into_iter()
        .filter(|id| !in_sequence.contains(id))
        .map(String::from)
        .collect()
}

fn base_neighbor_placements<'a>(
    base_ids: &'a [String],
    side_order: &'a [String],
) -> HashMap<&'a str, (Option<&'a str>, Option<&'a str>)> {
    let base_set: HashSet<&str> = base_ids.iter().map(String::as_str).collect();
    let mut prev_map: HashMap<&str, Option<&str>> = HashMap::new();
    let mut next_map: HashMap<&str, Option<&str>> = HashMap::new();

    let mut neighbor: Option<&str> = None;
    for id in side_order {
        if !base_set.contains(id.as_str()) {
            continue;
        }
        prev_map.insert(id.as_str(), neighbor);
        neighbor = Some(id.as_str());
    }

    let mut neighbor: Option<&str> = None;
    for id in side_order.iter().rev() {
        if !base_set.contains(id.as_str()) {
            continue;
        }
        next_map.insert(id.as_str(), neighbor);
        neighbor = Some(id.as_str());
    }

    base_ids
        .iter()
        .map(|id| {
            let s = id.as_str();
            (
                s,
                (
                    prev_map.get(s).copied().flatten(),
                    next_map.get(s).copied().flatten(),
                ),
            )
        })
        .collect()
}

fn apply_side_moves(
    result: &mut Vec<String>,
    side_order: &[String],
    base_set: &HashSet<&str>,
    moved_ids: &HashSet<String>,
) {
    for side_index in 0..side_order.len() {
        let id = &side_order[side_index];
        if base_set.contains(id.as_str()) && !moved_ids.contains(id) {
            continue;
        }

        if let Some(existing) = result.iter().position(|x| x == id) {
            result.remove(existing);
        }

        let mut inserted = false;
        for index in (0..side_index).rev() {
            if let Some(anchor) = result.iter().position(|x| x == &side_order[index]) {
                result.insert(anchor + 1, id.clone());
                inserted = true;
                break;
            }
        }
        if inserted {
            continue;
        }

        for item in side_order.iter().skip(side_index + 1) {
            if let Some(anchor) = result.iter().position(|x| x == item) {
                result.insert(anchor, id.clone());
                inserted = true;
                break;
            }
        }
        if !inserted {
            result.push(id.clone());
        }
    }
}

/// Merge collection ordering from a saved `base`, local `ours`, and remote `theirs` (`mergeOrder.js`).
pub fn merge_id_order(
    base: &[String],
    ours: &[String],
    theirs: &[String],
    present_ids: &[String],
) -> Result<MergeOrderResult, OpsError> {
    for (name, list) in [
        ("base", base),
        ("ours", ours),
        ("theirs", theirs),
        ("presentIds", present_ids),
    ] {
        let mut seen = HashSet::with_capacity(list.len());
        for id in list {
            if !seen.insert(id.as_str()) {
                return Err(OpsError::Operation(format!(
                    "{name} must not contain duplicate IDs."
                )));
            }
        }
    }

    let present: HashSet<&str> = present_ids.iter().map(String::as_str).collect();
    let base_order: Vec<String> = base
        .iter()
        .filter(|id| present.contains(id.as_str()))
        .cloned()
        .collect();
    let base_set: HashSet<&str> = base_order.iter().map(String::as_str).collect();
    let base_positions: HashMap<&str, usize> = base_order
        .iter()
        .enumerate()
        .map(|(i, id)| (id.as_str(), i))
        .collect();
    let local_order: Vec<String> = ours
        .iter()
        .filter(|id| present.contains(id.as_str()))
        .cloned()
        .collect();
    let remote_order: Vec<String> = theirs
        .iter()
        .filter(|id| present.contains(id.as_str()))
        .cloned()
        .collect();

    let local_moves = moved_base_ids(&base_positions, &local_order);
    let remote_moves = moved_base_ids(&base_positions, &remote_order);
    let local_placements = base_neighbor_placements(&base_order, &local_order);
    let remote_placements = base_neighbor_placements(&base_order, &remote_order);

    let mut result = base_order.clone();
    apply_side_moves(&mut result, &remote_order, &base_set, &remote_moves);
    apply_side_moves(&mut result, &local_order, &base_set, &local_moves);

    let placed: HashSet<&str> = result.iter().map(String::as_str).collect();
    let mut remaining: Vec<String> = present_ids
        .iter()
        .filter(|id| !placed.contains(id.as_str()))
        .cloned()
        .collect();
    remaining.sort();
    result.extend(remaining);

    let mut conflict_set: HashSet<&str> = HashSet::new();
    for id in &local_moves {
        if !remote_moves.contains(id) {
            continue;
        }
        if let (Some(loc), Some(rem)) = (
            local_placements.get(id.as_str()),
            remote_placements.get(id.as_str()),
        )
            && loc != rem {
                conflict_set.insert(id.as_str());
            }
    }
    let conflict_ids: Vec<String> = base_order
        .iter()
        .filter(|id| conflict_set.contains(id.as_str()))
        .cloned()
        .collect();

    Ok(MergeOrderResult {
        ids: result,
        conflict_ids,
    })
}

#[derive(Debug, Clone)]
struct IndexedEntity {
    owner: Option<String>,
    properties: Map<String, Value>,
    source: Value,
    path: Vec<String>,
}

#[derive(Debug, Default)]
struct IndexedDoc {
    document: Map<String, Value>,
    scenes: BTreeMap<String, IndexedEntity>,
    layers: BTreeMap<String, IndexedEntity>,
    animations: BTreeMap<String, IndexedEntity>,
    orders: HashMap<String, Vec<String>>,
    scene_keys_order: Vec<String>,
    layer_keys_order: Vec<String>,
    anim_keys_order: Vec<String>,
}

fn add_indexed_animations(
    result: &mut IndexedDoc,
    animations: &[Value],
    owner: &str,
    path: &[String],
) -> Result<(), OpsError> {
    let mut order = Vec::with_capacity(animations.len());
    for anim in animations {
        let obj = anim
            .as_object()
            .ok_or_else(|| OpsError::Operation("Animation entry must be an object.".to_string()))?;
        let id = obj
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| OpsError::Operation("Animation must have a string id.".to_string()))?
            .to_string();
        if result.animations.contains_key(&id) {
            return Err(OpsError::Operation(
                "Animation IDs must be unique before merging.".to_string(),
            ));
        }
        order.push(id.clone());
        let mut props = obj.clone();
        let children = props.remove("animations");
        let mut anim_path = path.to_vec();
        anim_path.push(id.clone());
        result.anim_keys_order.push(id.clone());
        result.animations.insert(
            id.clone(),
            IndexedEntity {
                owner: Some(owner.to_string()),
                properties: props,
                source: anim.clone(),
                path: anim_path.clone(),
            },
        );
        if obj.get("kind").and_then(Value::as_str) == Some("composed") {
            let child_list = children
                .as_ref()
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mut child_path = anim_path;
            child_path.push("animations".to_string());
            add_indexed_animations(result, child_list, &format!("animation:{id}"), &child_path)?;
        }
    }
    result.orders.insert(owner.to_string(), order);
    Ok(())
}

fn index_document_value(doc_val: &Value) -> Result<IndexedDoc, OpsError> {
    let obj = doc_val
        .as_object()
        .ok_or_else(|| OpsError::Operation("Document must be a JSON object.".to_string()))?;
    let mut result = IndexedDoc::default();
    for (k, v) in obj {
        if k != "scenes" {
            result.document.insert(k.clone(), v.clone());
        }
    }
    let scenes = obj
        .get("scenes")
        .and_then(Value::as_array)
        .ok_or_else(|| OpsError::Operation("Document must have a scenes array.".to_string()))?;

    let mut scene_order = Vec::with_capacity(scenes.len());
    for scene in scenes {
        let sobj = scene
            .as_object()
            .ok_or_else(|| OpsError::Operation("Scene entry must be an object.".to_string()))?;
        let sid = sobj
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| OpsError::Operation("Scene must have a string id.".to_string()))?
            .to_string();
        if result.scenes.contains_key(&sid) {
            return Err(OpsError::Operation(
                "Scene IDs must be unique before merging.".to_string(),
            ));
        }
        scene_order.push(sid.clone());
        let mut sprops = sobj.clone();
        let layers_val = sprops.remove("layers");
        let bg_anims_val = sprops.remove("backgroundAnimations");

        result.scene_keys_order.push(sid.clone());
        result.scenes.insert(
            sid.clone(),
            IndexedEntity {
                owner: None,
                properties: sprops,
                source: scene.clone(),
                path: vec!["scenes".to_string(), sid.clone()],
            },
        );

        let bg_anims = bg_anims_val
            .as_ref()
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        add_indexed_animations(
            &mut result,
            bg_anims,
            &format!("scene:{sid}:background"),
            &[
                "scenes".to_string(),
                sid.clone(),
                "backgroundAnimations".to_string(),
            ],
        )?;

        let layers = layers_val
            .as_ref()
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let mut layer_order = Vec::with_capacity(layers.len());
        for layer in layers {
            let lobj = layer
                .as_object()
                .ok_or_else(|| OpsError::Operation("Layer entry must be an object.".to_string()))?;
            let lid = lobj
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| OpsError::Operation("Layer must have a string id.".to_string()))?
                .to_string();
            if result.layers.contains_key(&lid) {
                return Err(OpsError::Operation(
                    "Layer IDs must be unique before merging.".to_string(),
                ));
            }
            layer_order.push(lid.clone());
            let mut lprops = lobj.clone();
            let anims_val = lprops.remove("animations");
            let lpath = vec![
                "scenes".to_string(),
                sid.clone(),
                "layers".to_string(),
                lid.clone(),
            ];
            result.layer_keys_order.push(lid.clone());
            result.layers.insert(
                lid.clone(),
                IndexedEntity {
                    owner: Some(sid.clone()),
                    properties: lprops,
                    source: layer.clone(),
                    path: lpath.clone(),
                },
            );
            let anims = anims_val
                .as_ref()
                .and_then(Value::as_array)
                .map(Vec::as_slice)
                .unwrap_or(&[]);
            let mut anim_path = lpath;
            anim_path.push("animations".to_string());
            add_indexed_animations(&mut result, anims, &format!("layer:{lid}"), &anim_path)?;
        }
        result
            .orders
            .insert(format!("scene:{sid}:layers"), layer_order);
    }
    result.orders.insert("scenes".to_string(), scene_order);
    Ok(result)
}

fn merge_value(
    previous: Option<&Value>,
    left: Option<&Value>,
    right: Option<&Value>,
    path: &[String],
    force_object: bool,
    preserve_changed_ours: bool,
    conflicts: &mut Vec<MergeConflict>,
) -> Option<Value> {
    if left.is_none() || right.is_none() {
        if left.is_none() && right.is_none() {
            return None;
        }
        if previous.is_none() {
            return left.or(right).cloned();
        }
        let prev = previous.unwrap();
        if preserve_changed_ours
            && let (Some(l), None) = (left, right)
                && !same_json_value(l, prev) {
                    return Some(l.clone());
                }
        let surviving = left.or(right).unwrap();
        if !same_json_value(surviving, prev) {
            conflicts.push(MergeConflict {
                path: path.to_vec(),
                ours: left.cloned().unwrap_or(Value::Null),
                theirs: right.cloned().unwrap_or(Value::Null),
                ours_deleted: left.is_none(),
                theirs_deleted: right.is_none(),
                resolution: ConflictResolution::Deleted,
                kind: None,
                ids: None,
            });
        }
        return None;
    }

    let l = left.unwrap();
    let r = right.unwrap();
    let key = path.last().map(String::as_str);

    if l.is_object() && r.is_object() && (force_object || !is_atomic_property(key)) {
        let lobj = l.as_object().unwrap();
        let robj = r.as_object().unwrap();
        let pobj = previous.and_then(Value::as_object);
        let mut fields: Vec<String> = Vec::new();
        let mut seen = HashSet::new();
        if let Some(po) = pobj {
            for k in po.keys() {
                if seen.insert(k.clone()) {
                    fields.push(k.clone());
                }
            }
        }
        for k in lobj.keys() {
            if seen.insert(k.clone()) {
                fields.push(k.clone());
            }
        }
        for k in robj.keys() {
            if seen.insert(k.clone()) {
                fields.push(k.clone());
            }
        }
        let mut merged = Map::new();
        for field in fields {
            let mut next_path = path.to_vec();
            next_path.push(field.clone());
            let item = merge_value(
                pobj.and_then(|m| m.get(&field)),
                lobj.get(&field),
                robj.get(&field),
                &next_path,
                false,
                preserve_changed_ours,
                conflicts,
            );
            if let Some(val) = item {
                merged.insert(field, val);
            }
        }
        return Some(Value::Object(merged));
    }

    if same_json_value(l, r) {
        return Some(l.clone());
    }
    if let Some(prev) = previous {
        if same_json_value(l, prev) {
            return Some(r.clone());
        }
        if same_json_value(r, prev) {
            return Some(l.clone());
        }
    }
    conflicts.push(MergeConflict {
        path: path.to_vec(),
        ours: l.clone(),
        theirs: r.clone(),
        ours_deleted: false,
        theirs_deleted: false,
        resolution: ConflictResolution::Ours,
        kind: None,
        ids: None,
    });
    Some(l.clone())
}

#[derive(Debug, Clone)]
struct MergedEntity {
    properties: Map<String, Value>,
    owner: Option<String>,
}

fn collect_entity_ids(
    before_order: &[String],
    local_order: &[String],
    remote_order: &[String],
) -> Vec<String> {
    let mut ids = Vec::new();
    let mut seen = HashSet::new();
    for list in [before_order, local_order, remote_order] {
        for id in list {
            if seen.insert(id.clone()) {
                ids.push(id.clone());
            }
        }
    }
    ids
}

fn merge_entity_map(
    ids: &[String],
    before_map: &BTreeMap<String, IndexedEntity>,
    local_map: &BTreeMap<String, IndexedEntity>,
    remote_map: &BTreeMap<String, IndexedEntity>,
    owner_field_name: Option<&str>,
    preserve_changed_ours: bool,
    conflicts: &mut Vec<MergeConflict>,
) -> HashMap<String, MergedEntity> {
    let mut merged = HashMap::new();
    for id in ids {
        let prev = before_map.get(id);
        let left = local_map.get(id);
        let right = remote_map.get(id);
        let path = left
            .or(right)
            .or(prev)
            .map(|e| e.path.clone())
            .unwrap_or_default();

        if left.is_none() || right.is_none() {
            if prev.is_none() {
                if let Some(surviving) = left.or(right) {
                    merged.insert(
                        id.clone(),
                        MergedEntity {
                            properties: surviving.properties.clone(),
                            owner: surviving.owner.clone(),
                        },
                    );
                }
                continue;
            }
            let prev_ent = prev.unwrap();
            if preserve_changed_ours
                && let (Some(l), None) = (left, right)
                    && (!same_json_value(&l.source, &prev_ent.source) || l.owner != prev_ent.owner) {
                        merged.insert(
                            id.clone(),
                            MergedEntity {
                                properties: l.properties.clone(),
                                owner: l.owner.clone(),
                            },
                        );
                        continue;
                    }
            if let Some(surviving) = left.or(right) {
                let props_changed = !same_json_value(
                    &Value::Object(surviving.properties.clone()),
                    &Value::Object(prev_ent.properties.clone()),
                );
                if props_changed || surviving.owner != prev_ent.owner {
                    conflicts.push(MergeConflict {
                        path,
                        ours: left
                            .map(|e| Value::Object(e.properties.clone()))
                            .unwrap_or(Value::Null),
                        theirs: right
                            .map(|e| Value::Object(e.properties.clone()))
                            .unwrap_or(Value::Null),
                        ours_deleted: left.is_none(),
                        theirs_deleted: right.is_none(),
                        resolution: ConflictResolution::Deleted,
                        kind: None,
                        ids: None,
                    });
                }
            }
            continue;
        }

        let l = left.unwrap();
        let r = right.unwrap();
        let prev_val = prev.map(|p| Value::Object(p.properties.clone()));
        let l_val = Value::Object(l.properties.clone());
        let r_val = Value::Object(r.properties.clone());
        let props = merge_value(
            prev_val.as_ref(),
            Some(&l_val),
            Some(&r_val),
            &path,
            true,
            preserve_changed_ours,
            conflicts,
        )
        .and_then(|v| match v {
            Value::Object(m) => Some(m),
            _ => None,
        })
        .unwrap_or_default();

        let owner = if let Some(field) = owner_field_name {
            let mut owner_path = path.clone();
            owner_path.push(field.to_string());
            let prev_owner = prev.and_then(|p| p.owner.as_ref()).map(|s| Value::String(s.clone()));
            let l_owner = l.owner.as_ref().map(|s| Value::String(s.clone()));
            let r_owner = r.owner.as_ref().map(|s| Value::String(s.clone()));
            merge_value(
                prev_owner.as_ref(),
                l_owner.as_ref(),
                r_owner.as_ref(),
                &owner_path,
                false,
                preserve_changed_ours,
                conflicts,
            )
            .and_then(|v| v.as_str().map(String::from))
        } else {
            None
        };

        merged.insert(
            id.clone(),
            MergedEntity {
                properties: props,
                owner,
            },
        );
    }
    merged
}

/// Three-way document merge (`engine/documentMerge.js`).
///
/// `current` (ours) is the later/local save and wins conflicting values; deleting an existing
/// item wins over editing it. Returns the merged normalized `Document` and all detected conflicts.
pub fn merge_documents(
    base: &Document,
    current: &Document,
    incoming: &Document,
) -> Result<MergeResult, OpsError> {
    merge_documents_with_options(base, current, incoming, MergeOptions::default())
}

/// Three-way document merge with explicit options (`preserve_changed_ours`).
pub fn merge_documents_with_options(
    base: &Document,
    current: &Document,
    incoming: &Document,
    options: MergeOptions,
) -> Result<MergeResult, OpsError> {
    if base.id != current.id || base.id != incoming.id {
        return Err(OpsError::Operation(
            "A merge requires three versions of the same file.".to_string(),
        ));
    }

    let base_val = serde_json::to_value(base)
        .map_err(|e| OpsError::Operation(format!("Failed to serialize base document: {e}")))?;
    let current_val = serde_json::to_value(current)
        .map_err(|e| OpsError::Operation(format!("Failed to serialize current document: {e}")))?;
    let incoming_val = serde_json::to_value(incoming)
        .map_err(|e| OpsError::Operation(format!("Failed to serialize incoming document: {e}")))?;

    let (merged_val, conflicts) =
        merge_document_values(&base_val, &current_val, &incoming_val, options)?;
    let document = parse_document_value(merged_val)?;
    Ok(MergeResult {
        document,
        conflicts,
    })
}

/// Low-level JSON three-way document merge (without re-running `parse_document_value`).
pub fn merge_document_values(
    base: &Value,
    ours: &Value,
    theirs: &Value,
    options: MergeOptions,
) -> Result<(Value, Vec<MergeConflict>), OpsError> {
    let base_id = base.get("id").and_then(Value::as_str);
    let ours_id = ours.get("id").and_then(Value::as_str);
    let theirs_id = theirs.get("id").and_then(Value::as_str);
    if base_id.is_none() || base_id != ours_id || base_id != theirs_id {
        return Err(OpsError::Operation(
            "A merge requires three versions of the same file.".to_string(),
        ));
    }

    let before = index_document_value(base)?;
    let local = index_document_value(ours)?;
    let remote = index_document_value(theirs)?;

    let mut conflicts: Vec<MergeConflict> = Vec::new();
    let preserve = options.preserve_changed_ours;

    let scene_ids = collect_entity_ids(
        &before.scene_keys_order,
        &local.scene_keys_order,
        &remote.scene_keys_order,
    );
    let layer_ids = collect_entity_ids(
        &before.layer_keys_order,
        &local.layer_keys_order,
        &remote.layer_keys_order,
    );
    let anim_ids = collect_entity_ids(
        &before.anim_keys_order,
        &local.anim_keys_order,
        &remote.anim_keys_order,
    );

    let scenes = merge_entity_map(
        &scene_ids,
        &before.scenes,
        &local.scenes,
        &remote.scenes,
        None,
        preserve,
        &mut conflicts,
    );
    let layers = merge_entity_map(
        &layer_ids,
        &before.layers,
        &local.layers,
        &remote.layers,
        Some("sceneId"),
        preserve,
        &mut conflicts,
    );
    let animations = merge_entity_map(
        &anim_ids,
        &before.animations,
        &local.animations,
        &remote.animations,
        Some("animationOwner"),
        preserve,
        &mut conflicts,
    );

    // Cycle detection across merged composed animation owners.
    let mut checked_owners: HashSet<String> = HashSet::new();
    for id in animations.keys() {
        let mut chain: HashSet<String> = HashSet::new();
        let mut current = id.clone();
        while animations.contains_key(&current) && !checked_owners.contains(&current) {
            if !chain.insert(current.clone()) {
                return Err(OpsError::Operation(
                    "Merged animation groups form a cycle.".to_string(),
                ));
            }
            let owner = animations
                .get(&current)
                .and_then(|e| e.owner.as_deref())
                .unwrap_or("");
            if let Some(rest) = owner.strip_prefix("animation:") {
                current = rest.to_string();
            } else {
                break;
            }
        }
        checked_owners.extend(chain);
    }

    let mut layers_by_scene: HashMap<String, Vec<String>> = HashMap::new();
    for lid in &layer_ids {
        if let Some(ent) = layers.get(lid)
            && let Some(ref owner) = ent.owner {
                layers_by_scene
                    .entry(owner.clone())
                    .or_default()
                    .push(lid.clone());
            }
    }

    let mut anims_by_owner: HashMap<String, Vec<String>> = HashMap::new();
    for aid in &anim_ids {
        if let Some(ent) = animations.get(aid)
            && let Some(ref owner) = ent.owner {
                anims_by_owner
                    .entry(owner.clone())
                    .or_default()
                    .push(aid.clone());
            }
    }

    let indexes = [&before, &local, &remote];
    let ordered = |owner: &str,
                   present: &[String],
                   path: &[String],
                   conflicts: &mut Vec<MergeConflict>|
     -> Result<Vec<String>, OpsError> {
        let empty = Vec::new();
        let b_list = indexes[0].orders.get(owner).unwrap_or(&empty);
        let l_list = indexes[1].orders.get(owner).unwrap_or(&empty);
        let r_list = indexes[2].orders.get(owner).unwrap_or(&empty);
        let res = merge_id_order(b_list, l_list, r_list, present)?;
        if !res.conflict_ids.is_empty() {
            conflicts.push(MergeConflict {
                path: path.to_vec(),
                ours: Value::Array(l_list.iter().cloned().map(Value::String).collect()),
                theirs: Value::Array(r_list.iter().cloned().map(Value::String).collect()),
                ours_deleted: false,
                theirs_deleted: false,
                resolution: ConflictResolution::Ours,
                kind: Some("order".to_string()),
                ids: Some(res.conflict_ids),
            });
        }
        Ok(res.ids)
    };

    #[allow(clippy::too_many_arguments)]
    fn build_animation_list(
        owner: &str,
        path: &[String],
        animations: &HashMap<String, MergedEntity>,
        anims_by_owner: &HashMap<String, Vec<String>>,
        indexes: &[&IndexedDoc; 3],
        visiting: &mut HashSet<String>,
        conflicts: &mut Vec<MergeConflict>,
    ) -> Result<Vec<Value>, OpsError> {
        let empty = Vec::new();
        let present = anims_by_owner.get(owner).unwrap_or(&empty);
        let b_list = indexes[0].orders.get(owner).unwrap_or(&empty);
        let l_list = indexes[1].orders.get(owner).unwrap_or(&empty);
        let r_list = indexes[2].orders.get(owner).unwrap_or(&empty);
        let res = merge_id_order(b_list, l_list, r_list, present)?;
        if !res.conflict_ids.is_empty() {
            conflicts.push(MergeConflict {
                path: path.to_vec(),
                ours: Value::Array(l_list.iter().cloned().map(Value::String).collect()),
                theirs: Value::Array(r_list.iter().cloned().map(Value::String).collect()),
                ours_deleted: false,
                theirs_deleted: false,
                resolution: ConflictResolution::Ours,
                kind: Some("order".to_string()),
                ids: Some(res.conflict_ids),
            });
        }
        let mut out = Vec::with_capacity(res.ids.len());
        for id in res.ids {
            if !visiting.insert(id.clone()) {
                return Err(OpsError::Operation(
                    "Merged animation groups form a cycle.".to_string(),
                ));
            }
            let mut anim = animations
                .get(&id)
                .map(|e| e.properties.clone())
                .unwrap_or_default();
            if anim.get("kind").and_then(Value::as_str) == Some("composed") {
                let mut child_path = path.to_vec();
                child_path.push(id.clone());
                child_path.push("animations".to_string());
                let children = build_animation_list(
                    &format!("animation:{id}"),
                    &child_path,
                    animations,
                    anims_by_owner,
                    indexes,
                    visiting,
                    conflicts,
                )?;
                anim.insert("animations".to_string(), Value::Array(children));
            }
            visiting.remove(&id);
            out.push(Value::Object(anim));
        }
        Ok(out)
    }

    let doc_prev = Value::Object(before.document.clone());
    let doc_left = Value::Object(local.document.clone());
    let doc_right = Value::Object(remote.document.clone());
    let mut merged_doc = merge_value(
        Some(&doc_prev),
        Some(&doc_left),
        Some(&doc_right),
        &[],
        true,
        preserve,
        &mut conflicts,
    )
    .and_then(|v| match v {
        Value::Object(m) => Some(m),
        _ => None,
    })
    .unwrap_or_default();

    let present_scenes: Vec<String> = scene_ids
        .iter()
        .filter(|id| scenes.contains_key(*id))
        .cloned()
        .collect();
    let ordered_scene_ids = ordered(
        "scenes",
        &present_scenes,
        &["scenes".to_string()],
        &mut conflicts,
    )?;

    let mut visiting = HashSet::new();
    let mut merged_scenes = Vec::with_capacity(ordered_scene_ids.len());
    for sid in ordered_scene_ids {
        let mut scene_obj = scenes
            .get(&sid)
            .map(|e| e.properties.clone())
            .unwrap_or_default();
        let empty = Vec::new();
        let present_layers = layers_by_scene.get(&sid).unwrap_or(&empty);
        let ordered_layer_ids = ordered(
            &format!("scene:{sid}:layers"),
            present_layers,
            &["scenes".to_string(), sid.clone(), "layers".to_string()],
            &mut conflicts,
        )?;
        let mut merged_layers = Vec::with_capacity(ordered_layer_ids.len());
        for lid in ordered_layer_ids {
            let mut layer_obj = layers
                .get(&lid)
                .map(|e| e.properties.clone())
                .unwrap_or_default();
            let anim_list = build_animation_list(
                &format!("layer:{lid}"),
                &[
                    "scenes".to_string(),
                    sid.clone(),
                    "layers".to_string(),
                    lid.clone(),
                    "animations".to_string(),
                ],
                &animations,
                &anims_by_owner,
                &indexes,
                &mut visiting,
                &mut conflicts,
            )?;
            layer_obj.insert("animations".to_string(), Value::Array(anim_list));
            merged_layers.push(Value::Object(layer_obj));
        }
        scene_obj.insert("layers".to_string(), Value::Array(merged_layers));
        let bg_anims = build_animation_list(
            &format!("scene:{sid}:background"),
            &[
                "scenes".to_string(),
                sid.clone(),
                "backgroundAnimations".to_string(),
            ],
            &animations,
            &anims_by_owner,
            &indexes,
            &mut visiting,
            &mut conflicts,
        )?;
        scene_obj.insert(
            "backgroundAnimations".to_string(),
            Value::Array(bg_anims),
        );
        merged_scenes.push(Value::Object(scene_obj));
    }

    merged_doc.insert("scenes".to_string(), Value::Array(merged_scenes));
    Ok((Value::Object(merged_doc), conflicts))
}
