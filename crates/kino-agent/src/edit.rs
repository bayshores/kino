//! `edit` verb: atomic document editing via `translate` auto-repair, `blocks_bridge` high-level
//! ops, `kino_ops::apply_operations`, retry cache `E1` for refused edits, `dryRun`, idempotent
//! `receiptId`, revision history snapshots + 3-way merge on concurrent edits, and crew lock checks.

use std::collections::BTreeMap;
use std::path::PathBuf;

use chrono::Utc;
use kino_ops::{OperationContext, apply_operations};
use kino_schema::Document;
use kino_store::{UpdateProjectOptions, create_operation_request, current_turn};
use serde_json::{Value, json};

use crate::AgentService;
use crate::blocks_bridge::{expand_block_op, is_block_op};
use crate::board::settle_board;
use crate::brief::load_brief;
use crate::crew::{ClaimResult, LockMode, changed_parts_documents};
use crate::doc_ops::{expand_doc_op, is_doc_op};
use crate::refs::{RefKind, RefResolver, assign_codes, code_of};
use crate::scene_ops::{SceneBuilder, is_scene_op, picked_families};
use crate::stage_media::StageMedia;
use crate::translate::{WHEN_WORDS, translate_operations_all};
use crate::types::{AgentError, CallerContext, ToolResponse};

/// How many refused edits are kept, and how large their file may grow: the oldest go first.
const MAX_REFUSED_KEPT: usize = 32;
const MAX_REFUSED_BYTES: usize = 2_000_000;

fn resolve_project_id(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<String, AgentError> {
    input
        .get("project")
        .or_else(|| input.get("projectId"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| caller.project_id.clone())
        .or_else(|| svc.current_project().read())
        .ok_or_else(|| {
            AgentError::NotFound(
                "No open project. Pass project=\"<id>\" or open one first.".to_string(),
            )
        })
}

/// How long a refused edit can be sent again.
const REFUSED_KEPT_MINUTES: i64 = 30;

/// Refused edits live in one small file, so `retry` also works from the `kino` command, where
/// every call is a new process.
fn refused_edits_path(svc: &AgentService) -> PathBuf {
    svc.config()
        .data_dir
        .join("agent")
        .join("refused-edits.json")
}

/// The refused edits that can still be sent again, oldest first, as `{code, projectId, input, cachedAt}`.
fn read_refused_edits(svc: &AgentService) -> Vec<Value> {
    let Ok(bytes) = std::fs::read(refused_edits_path(svc)) else {
        return Vec::new();
    };
    let mut entries: Vec<Value> = serde_json::from_slice(&bytes).unwrap_or_default();
    entries.retain(|entry| {
        entry["cachedAt"]
            .as_str()
            .and_then(|at| chrono::DateTime::parse_from_rfc3339(at).ok())
            .is_some_and(|at| {
                Utc::now().signed_duration_since(at).num_minutes() < REFUSED_KEPT_MINUTES
            })
    });
    entries
}

/// Save a refused edit under a code (E1, E2, ...). Its ops are kept as `ops`, so a later `fix`
/// can name them by number.
async fn cache_refused_edit(svc: &AgentService, project_id: &str, mut payload: Value) -> String {
    if let Ok(ops) = extract_raw_ops(&payload)
        && let Some(obj) = payload.as_object_mut()
    {
        for key in ["operations", "op", "type"] {
            obj.remove(key);
        }
        obj.insert("ops".to_string(), Value::Array(ops));
    }
    let _one_writer = svc.refused_edits().lock().await;
    let mut entries = read_refused_edits(svc);
    let last = entries
        .iter()
        .filter_map(|entry| {
            entry["code"]
                .as_str()?
                .strip_prefix('E')?
                .parse::<u64>()
                .ok()
        })
        .max()
        .unwrap_or(0);
    let code = format!("E{}", last + 1);
    entries.push(json!({
        "code": code,
        "projectId": project_id,
        "input": payload,
        "cachedAt": Utc::now().to_rfc3339(),
    }));
    let surplus = entries.len().saturating_sub(MAX_REFUSED_KEPT);
    entries.drain(..surplus);
    let mut bytes = serde_json::to_vec(&entries).unwrap_or_default();
    while bytes.len() > MAX_REFUSED_BYTES && entries.len() > 1 {
        entries.remove(0);
        bytes = serde_json::to_vec(&entries).unwrap_or_default();
    }
    // On a failed write (a full disk) the retry answers that the code is gone and to send the
    // operations again, so the edit itself is never lost.
    let _ = kino_store::write_atomic(&refused_edits_path(svc), &bytes);
    code
}

/// What an agent sends next after a refusal: strictly one valid-JSON executable call.
fn retry_next(code: &str, number: usize) -> String {
    let mut fix = serde_json::Map::new();
    fix.insert(number.to_string(), json!({}));
    retry_next_with_fix(code, fix)
}

/// Build a single valid-JSON retry call carrying pre-filled per-op fixes.
fn retry_next_with_fix(code: &str, fix: serde_json::Map<String, Value>) -> String {
    format!(
        "edit {}",
        json!({ "retry": code, "fix": Value::Object(fix) })
    )
}

/// The answer for an edit refused while applying op `number` (nothing was saved).
fn refusal(code: &str, kind: &str, number: usize, op_type: &str, why: &str) -> ToolResponse {
    let mut resp = ToolResponse::error(
        kind,
        format!("Operation {number} ({op_type}): {why} (retryId: {code})"),
    )
    .with_exit_code(2)
    .with_next(retry_next(code, number));
    if let Some(obj) = resp.data.as_object_mut() {
        obj.insert("opIndex".to_string(), json!(number));
        obj.insert("opType".to_string(), json!(op_type));
        obj.insert("retryId".to_string(), json!(code));
    }
    resp
}

/// The answer for an edit refused with one or more batch op failures (nothing was saved).
fn batch_refusal(code: &str, refusals: &[OpRefusal]) -> ToolResponse {
    let first = &refusals[0];
    let mistakes = distinct(refusals);
    let lines: Vec<String> = mistakes.iter().map(|same| told(same)).collect();
    let fixes: serde_json::Map<String, Value> = refusals
        .iter()
        .filter_map(|r| Some((r.number.to_string(), r.fix.as_deref()?.clone())))
        .collect();
    let next = if !fixes.is_empty() {
        retry_next_with_fix(code, fixes)
    } else if !first.op_type.is_empty() {
        format!(
            "library {}",
            json!({ "topic": "op", "name": first.op_type })
        )
    } else {
        "status {}".to_string()
    };
    let mut resp = ToolResponse::error(
        first.code,
        format!("{} (retryId: {code})", lines.join("; ")),
    )
    .with_exit_code(2)
    .with_next(next);
    if let Some(obj) = resp.data.as_object_mut() {
        obj.insert("opIndex".to_string(), json!(first.number));
        obj.insert("opType".to_string(), json!(first.op_type));
        obj.insert("retryId".to_string(), json!(code));
        obj.insert(
            "errors".to_string(),
            Value::Array(
                mistakes
                    .iter()
                    .map(|same| {
                        let r = same[0];
                        let mut error = json!({
                            "opIndex": r.number,
                            "opType": r.op_type,
                            "code": r.code,
                            "message": r.message,
                        });
                        if same.len() > 1 {
                            let numbers = same.iter().map(|r| r.number);
                            error["opIndexes"] = numbers.collect();
                        }
                        error
                    })
                    .collect(),
            ),
        );
    }
    resp
}

/// The layer a program's mistake is on, and the mistake itself.
fn program_mistake(message: &str) -> Option<(&str, &str)> {
    let why = message.strip_prefix("operation error: ").unwrap_or(message);
    why.strip_prefix("The program on ")?.split_once(": ")
}

/// The refusals with the ones that say the same thing together: one program put on many layers
/// has its mistake once.
fn distinct(refusals: &[OpRefusal]) -> Vec<Vec<&OpRefusal>> {
    let mistake =
        |r: &OpRefusal| program_mistake(&r.message).map_or(r.message.clone(), |m| m.1.into());
    let mut out: Vec<(String, Vec<&OpRefusal>)> = Vec::new();
    for refusal in refusals {
        let said = mistake(refusal);
        match out.iter_mut().find(|(other, _)| *other == said) {
            Some((_, same)) => same.push(refusal),
            None => out.push((said, vec![refusal])),
        }
    }
    out.into_iter().map(|(_, same)| same).collect()
}

/// One mistake in words, with every op that has it.
fn told(same: &[&OpRefusal]) -> String {
    let first = same[0];
    let mut numbers: Vec<usize> = same.iter().map(|r| r.number).collect();
    numbers.dedup();
    let [number, more @ ..] = &numbers[..] else {
        return first.message.clone();
    };
    if more.is_empty() {
        return format!("Operation {number} ({}): {}", first.op_type, first.message);
    }
    let all: Vec<String> = numbers.iter().map(usize::to_string).collect();
    let why = match program_mistake(&first.message) {
        Some((_, why)) => format!("the same mistake in each program: {why}"),
        None => first.message.clone(),
    };
    format!("Operations {} ({}): {why}", all.join(", "), first.op_type)
}

/// A refused edit can be sent again only for the project it was refused on.
fn check_retry_entry(
    svc: &AgentService,
    entry: &Value,
    key: &str,
    input: &Value,
    caller: &CallerContext,
) -> Result<(), AgentError> {
    let saved_project = entry.get("projectId").and_then(Value::as_str).unwrap_or("");
    if let Ok(now_project) = resolve_project_id(svc, input, caller)
        && !saved_project.is_empty()
        && now_project != saved_project
    {
        return Err(AgentError::NotFound(format!(
            "{key} was refused on project \"{saved_project}\", not \"{now_project}\". Send the operations directly."
        )));
    }
    Ok(())
}

/// A new text layer sent without a width: `fit_new_text` measures it, which takes the fonts.
fn needs_text_size(op: &Value) -> bool {
    let sent = |key: &str| !op["properties"][key].is_null();
    op["type"] == "add_layer" && op["layerType"] == "text" && !sent("width") && !sent("textResize")
}

/// The whole edit sent again beside its retry code: `ops` adds a layer the refused edit adds too.
/// Taken as extra ops, every layer would be made twice.
fn sent_whole_again(saved: &[Value], extra: &[Value]) -> bool {
    let added = |ops: &[Value]| -> Vec<String> {
        ops.iter()
            .filter(|op| op["op"] == "add_layer" || op["type"] == "add_layer")
            .filter_map(|op| op["name"].as_str().map(str::to_string))
            .collect()
    };
    let before = added(saved);
    added(extra).iter().any(|name| before.contains(name))
}

/// Apply `retry`'s `fix` to the saved ops. Op numbers count from 0, as in "Operation N".
/// A whole op (it has `op` or `type`) replaces the op, a list replaces it with those ops, other
/// fields change the op's own fields (null removes one), null drops the op, and a number past
/// the last adds an op after them. `extra` ops are added at the end.
fn apply_fix(
    saved: &[Value],
    fix: Option<&Value>,
    extra: Vec<Value>,
    code: &str,
) -> Result<(Vec<Value>, String), AgentError> {
    let Some(fix) = fix.and_then(Value::as_object) else {
        return Err(AgentError::InvalidInput(
            "fix must be an object: {\"<op number>\": {fields to change}}.".to_string(),
        ));
    };
    let mut by_number: BTreeMap<usize, &Value> = BTreeMap::new();
    for (key, value) in fix {
        let is_canonical = !key.is_empty()
            && key.bytes().all(|b| b.is_ascii_digit())
            && (key.len() == 1 || !key.starts_with('0'));
        let number: usize = if is_canonical {
            key.parse().map_err(|_| {
                AgentError::InvalidInput(format!(
                    "fix key \"{key}\" is not an op number. {code} has {} op(s), numbered 0 to {}; a bigger number adds an op after them.",
                    saved.len(),
                    saved.len().saturating_sub(1)
                ))
            })?
        } else {
            return Err(AgentError::InvalidInput(format!(
                "fix key \"{key}\" is not an op number. {code} has {} op(s), numbered 0 to {}; a bigger number adds an op after them.",
                saved.len(),
                saved.len().saturating_sub(1)
            )));
        };
        by_number.insert(number, value);
    }
    let mut out = Vec::new();
    let mut touched = Vec::new();
    for (index, op) in saved.iter().enumerate() {
        let Some(change) = by_number.get(&index) else {
            out.push(op.clone());
            continue;
        };
        touched.push(index.to_string());
        match change {
            Value::Null => {}
            Value::Array(list) => out.extend(list.iter().cloned()),
            Value::Object(fields) => {
                let rename_only =
                    fields.len() == 1 && (fields.contains_key("op") || fields.contains_key("type"));
                if !rename_only && (fields.contains_key("op") || fields.contains_key("type")) {
                    out.push(Value::Object(fields.clone()));
                } else {
                    let mut patched = op.as_object().cloned().unwrap_or_default();
                    for (name, value) in fields {
                        if value.is_null() {
                            patched.remove(name);
                        } else if name == "properties"
                            && let Some(patch_props) = value.as_object()
                        {
                            // Merge `properties` patches without wiping untouched valid keys; strip
                            // pre-existing invalid layer property names so retrying with a valid
                            // replacement succeeds without explicitly passing `badKey: null`.
                            let kind = (patched.get("op"))
                                .or_else(|| patched.get("type"))
                                .and_then(Value::as_str);
                            let takes_times = matches!(kind, Some("add_layer" | "update_layer"));
                            let is_layer_op = takes_times || kind == Some("update_layers");
                            if let Some(existing_props) =
                                patched.get_mut("properties").and_then(Value::as_object_mut)
                            {
                                if is_layer_op {
                                    for bad in
                                        crate::op_fields::unknown_layer_properties(existing_props)
                                    {
                                        if !(takes_times && WHEN_WORDS.contains(&bad.as_str())) {
                                            existing_props.remove(&bad);
                                        }
                                    }
                                }
                                for (pk, pv) in patch_props {
                                    if pv.is_null() {
                                        existing_props.remove(pk);
                                    } else {
                                        existing_props.insert(pk.clone(), pv.clone());
                                    }
                                }
                            } else {
                                let filtered: serde_json::Map<String, Value> = patch_props
                                    .iter()
                                    .filter(|(_, pv)| !pv.is_null())
                                    .map(|(pk, pv)| (pk.clone(), pv.clone()))
                                    .collect();
                                if !filtered.is_empty() {
                                    patched.insert(name.clone(), Value::Object(filtered));
                                }
                            }
                        } else {
                            patched.insert(name.clone(), value.clone());
                        }
                    }
                    out.push(Value::Object(patched));
                }
            }
            _ => {
                return Err(AgentError::InvalidInput(format!(
                    "fix for op {index} must be an object (fields to change, or a whole op), a list of ops, or null to drop it."
                )));
            }
        }
    }
    for (number, change) in by_number.range(saved.len()..) {
        touched.push(number.to_string());
        match change {
            Value::Object(_) => out.push((*change).clone()),
            Value::Array(list) => out.extend(list.iter().cloned()),
            _ => {
                return Err(AgentError::InvalidInput(format!(
                    "fix key {number} is past the last op ({}), so it adds an op: send an op object or a list of ops.",
                    saved.len().saturating_sub(1)
                )));
            }
        }
    }
    out.extend(extra);
    if out.is_empty() {
        return Err(AgentError::InvalidInput(format!(
            "The fix drops every op of {code}, so there is nothing to send."
        )));
    }
    let summary = if touched.is_empty() {
        format!("retried {code} unchanged")
    } else {
        format!("retried {code} with fixes to op {}", touched.join(", "))
    };
    Ok((out, summary))
}

fn extract_raw_ops(input: &Value) -> Result<Vec<Value>, AgentError> {
    if let Some(arr) = input
        .get("ops")
        .or_else(|| input.get("operations"))
        .and_then(Value::as_array)
    {
        if arr.is_empty() {
            return Err(AgentError::InvalidInput(
                "edit requires at least one operation in \"ops\".".to_string(),
            ));
        }
        return Ok(arr.clone());
    }
    if let Some(single) = input.get("op") {
        if single.is_object() {
            return Ok(vec![single.clone()]);
        }
        if single.is_string() {
            return Ok(vec![input.clone()]);
        }
    }
    if input.get("type").is_some_and(Value::is_string) {
        return Ok(vec![input.clone()]);
    }
    Err(AgentError::InvalidInput(
        "edit requires \"ops\": [...] (or a single \"op\" object).".to_string(),
    ))
}

fn summarize_diff(before: &Document, after: &Document, codes: &kino_store::AgentCodes) -> Value {
    let before_scenes: BTreeMap<&str, usize> = before
        .scenes
        .iter()
        .map(|s| (s.id.as_str(), s.layers.len()))
        .collect();
    let after_scenes: BTreeMap<&str, usize> = after
        .scenes
        .iter()
        .map(|s| (s.id.as_str(), s.layers.len()))
        .collect();

    let mut added_scenes = Vec::new();
    let mut removed_scenes = Vec::new();
    for id in after_scenes.keys() {
        if !before_scenes.contains_key(id) {
            added_scenes.push(code_of(id, codes).unwrap_or(id).to_string());
        }
    }
    for id in before_scenes.keys() {
        if !after_scenes.contains_key(id) {
            removed_scenes.push(code_of(id, codes).unwrap_or(id).to_string());
        }
    }

    let before_layers: BTreeMap<&str, &kino_schema::Layer> = before
        .scenes
        .iter()
        .flat_map(|s| s.layers.iter())
        .map(|l| (l.id.as_str(), l))
        .collect();
    let after_layers: BTreeMap<&str, &kino_schema::Layer> = after
        .scenes
        .iter()
        .flat_map(|s| s.layers.iter())
        .map(|l| (l.id.as_str(), l))
        .collect();

    let mut added_layers = Vec::new();
    let mut removed_layers = Vec::new();
    let mut updated_layers = Vec::new();

    for (id, layer) in &after_layers {
        match before_layers.get(id) {
            None => added_layers.push(code_of(id, codes).unwrap_or(id).to_string()),
            Some(prev) if *prev != *layer => {
                updated_layers.push(code_of(id, codes).unwrap_or(id).to_string());
            }
            _ => {}
        }
    }
    for id in before_layers.keys() {
        if !after_layers.contains_key(id) {
            removed_layers.push(code_of(id, codes).unwrap_or(id).to_string());
        }
    }

    json!({
        "addedScenes": added_scenes,
        "removedScenes": removed_scenes,
        "addedLayers": added_layers,
        "updatedLayers": updated_layers,
        "removedLayers": removed_layers,
    })
}

/// Most layer ids one save records, so a turn's record stays small.
const MAX_TOUCHED_LAYERS: usize = 32;

/// The ids of the layers a save added or changed, in document order (at most 32): the app marks
/// them on the timeline and follows the agent to them.
pub(crate) fn touched_layer_ids(before: &Document, after: &Document) -> Vec<String> {
    let before_layers: BTreeMap<&str, &kino_schema::Layer> = before
        .scenes
        .iter()
        .flat_map(|s| s.layers.iter())
        .map(|l| (l.id.as_str(), l))
        .collect();
    after
        .scenes
        .iter()
        .flat_map(|s| s.layers.iter())
        .filter(|l| before_layers.get(l.id.as_str()) != Some(l))
        .take(MAX_TOUCHED_LAYERS)
        .map(|l| l.id.clone())
        .collect()
}

/// What a list of translated ops made of a document, without saving it.
pub(crate) struct AppliedOps {
    pub document: Document,
    pub engine_ops: Vec<Value>,
    pub notes: Vec<String>,
    pub meta: Vec<Value>,
    pub reports: Vec<Value>,
    /// References borrow_rhythm lent from: edit saves them in the project with its state write.
    pub borrowed_refs: Vec<String>,
    /// The last compose {footage} of the list: the scene the edit finishes, and its plan in words.
    pub footage: Option<crate::footage_compose::FootageWork>,
    /// cut_outs still being made when the other ops were applied: [the cut_out's number, then the
    /// numbers of the ops that use what it makes] and the cut-out's answer.
    pub deferred: Vec<(Vec<usize>, String)>,
}

/// The IDs a translated op makes, so the ops that use them wait with it (`createdIds`).
fn created_ids(op: &Value) -> Vec<String> {
    let kind = op.get("type").and_then(Value::as_str).unwrap_or("");
    let mut ids: Vec<Option<&Value>> = Vec::new();
    if ["add_layer", "add_scene", "insert_component", "add_sequence"].contains(&kind) {
        ids.push(op.pointer("/properties/id"));
    }
    if kind == "add_animation" {
        ids.push(op.get("id").or_else(|| op.pointer("/animation/id")));
    }
    if ["group_layers", "create_mask", "trace_image"].contains(&kind) {
        ids.push(op.get("groupId"));
    }
    if kind == "create_component_from_layers" {
        ids.extend([op.get("componentSceneId"), op.get("instanceId")]);
    }
    if kind == "isolate_voice" {
        ids.push(op.get("backgroundId"));
    }
    if kind == "make_sound" {
        ids.push(op.get("newId"));
    }
    if kind == "cut_out" {
        ids.push(op.get("cutoutId"));
    }
    let brought = op.get("copyIds").and_then(Value::as_object);
    ids.extend(brought.into_iter().flat_map(|c| c.values()).map(Some));
    for copy in op
        .get("copies")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        for chosen in copy.as_object().into_iter().flat_map(|c| c.values()) {
            ids.push(chosen.get("id"));
        }
    }
    ids.into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(String::from)
        .collect()
}

/// The IDs a translated op refers to (`referencedIds`).
fn referenced_ids(op: &Value) -> Vec<&str> {
    let kind = op.get("type").and_then(Value::as_str).unwrap_or("");
    let mut ids: Vec<Option<&Value>> = vec![
        op.get("sceneId"),
        op.get("animationId"),
        op.pointer("/properties/parentId"),
    ];
    for field in [
        "layerId",
        "referenceId",
        "parentId",
        "maskLayerId",
        "speechId",
        "toId",
        "duckId",
    ] {
        ids.push(op.get(field));
    }
    if kind != "create_component_from_layers" {
        ids.push(op.get("componentSceneId"));
    }
    for inputs in ["/inputs", "/properties/inputs", "/animation/inputs"] {
        let read = op.pointer(inputs).and_then(Value::as_object);
        ids.extend(
            read.into_iter()
                .flat_map(|layers| layers.values())
                .map(Some),
        );
    }
    let lists = match kind {
        "add_sequence" => vec!["scenes", "layerIds", "animationIds", "items"],
        "bend_time" => vec!["only", "keep", "layerIds", "animationIds", "items"],
        "duck_audio" => vec!["under", "layerIds", "animationIds", "items"],
        _ => vec!["layerIds", "animationIds", "items"],
    };
    for list in lists {
        for entry in op.get(list).and_then(Value::as_array).into_iter().flatten() {
            if entry.is_string() {
                ids.push(Some(entry));
            } else {
                ids.extend([entry.get("layerId"), entry.get("animationId")]);
            }
        }
    }
    ids.into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .filter(|id| !id.is_empty())
        .collect()
}

/// A cut_out put off while its cut-out is still being made: its number, the answer, and the
/// numbers of the ops that use what it makes.
struct Waiting {
    number: usize,
    message: String,
    with: std::collections::BTreeSet<usize>,
}

/// The receipt's `deferred` (`deferredReceipt`): each cut_out put off and why, and every op
/// number to send again, ascending.
pub(crate) fn deferred_receipt(deferred: &[(Vec<usize>, String)]) -> (Vec<Value>, Vec<usize>) {
    let shown = deferred
        .iter()
        .map(|(ops, message)| {
            let head = message.split(';').next().unwrap_or(message);
            let later = message
                .split_once("Send the same edit again")
                .and_then(|(_, rest)| rest.split_once(':'))
                .filter(|(when, _)| when.starts_with(" in "))
                .map_or(" in a minute", |(when, _)| when);
            let (were, them) = if ops.len() == 1 {
                ("This op was", "it")
            } else {
                ("These ops were", "them")
            };
            json!({
                "ops": ops,
                "why": format!("{head}. {were} not applied (the other ops of the edit were saved). Send {them} again{later}: the finished cut-out is kept, so it then answers at once."),
            })
        })
        .collect();
    let mut indexes: Vec<usize> = deferred.iter().flat_map(|(ops, _)| ops.clone()).collect();
    indexes.sort_unstable();
    indexes.dedup();
    (shown, indexes)
}

/// Why one op of a list could not be applied: its number as the agent counted it, its type, the
/// refusal code (`op_failed`, `block_failed`) and the words.
pub(crate) struct OpRefusal {
    pub number: usize,
    pub op_type: String,
    pub code: &'static str,
    pub message: String,
    /// The fields that make the op work, ready to send with `retry`.
    pub fix: Option<Box<Value>>,
}

/// Applies translated ops one after another to a copy of `doc`, returning the first refusal.
/// External callers (`footage_compose`, `try_clips`) keep their single-error contract.
pub(crate) async fn apply_agent_ops(
    svc: &AgentService,
    doc: &Document,
    resolver: &RefResolver,
    state: &kino_store::AgentState,
    default_scene_id: &str,
    operations: &[Value],
    sources: &[usize],
) -> Result<AppliedOps, OpRefusal> {
    apply_agent_ops_all(
        svc,
        doc,
        resolver,
        state,
        default_scene_id,
        operations,
        sources,
    )
    .await
    .map_err(|mut refusals| refusals.remove(0))
}

/// A refusal, with the start that works, for each op whose program can never show in `doc` or
/// whose fade hides its layer all along.
fn unseen_programs(doc: &Document, operations: &[Value], sources: &[usize]) -> Vec<OpRefusal> {
    let mut refusals = Vec::new();
    for (idx, op) in operations.iter().enumerate() {
        let op_type = op["type"].as_str().unwrap_or("");
        if op_type != "add_animation" && op_type != "update_animation" {
            continue;
        }
        let Some((message, start)) = crate::moment::never_shows(doc, op) else {
            continue;
        };
        let number = sources.get(idx).copied().unwrap_or(idx);
        // An op the agent sent as one: an add_layer with its animations is several here.
        let alone = sources.iter().filter(|source| **source == number).count() <= 1;
        let fix = if op_type == "update_animation" {
            json!({ "properties": { "start": start } })
        } else if op["animation"].is_object() {
            let mut animation = op["animation"].clone();
            animation["start"] = json!(start);
            json!({ "animation": animation })
        } else {
            json!({ "start": start })
        };
        refusals.push(OpRefusal {
            number,
            op_type: op_type.to_string(),
            code: "op_failed",
            message,
            fix: alone.then(|| Box::new(fix)),
        });
    }
    refusals
}

/// Applies translated ops one after another to a copy of `doc`, collecting ALL independent op
/// failures across the batch instead of failing fast on the first one. Nothing is saved.
pub(crate) async fn apply_agent_ops_all(
    svc: &AgentService,
    doc: &Document,
    resolver: &RefResolver,
    state: &kino_store::AgentState,
    default_scene_id: &str,
    operations: &[Value],
    sources: &[usize],
) -> Result<AppliedOps, Vec<OpRefusal>> {
    let mut working_doc = doc.clone();
    let mut engine_ops_applied: Vec<Value> = Vec::new();
    let mut block_notes: Vec<String> = Vec::new();
    let mut block_meta: Vec<Value> = Vec::new();
    let mut all_reports: Vec<Value> = Vec::new();
    let mut borrowed_refs: Vec<String> = Vec::new();
    let mut footage = None;
    let mut active_dna: Option<kino_schema::DirectionDna> = None;
    let mut op_ctx = OperationContext::default();
    // The fonts, and the media library's list, are only read when an op asks for them.
    let mut font_registry: Option<kino_text::FontRegistry> = None;
    let media_records = std::cell::OnceCell::new();
    let look_told = std::cell::Cell::new(false);
    let brief = load_brief(state);
    let style_spec = brief.style.as_ref();
    let refuse = |code: &'static str, number: usize, op_type: &str, message: String| OpRefusal {
        number,
        op_type: op_type.to_string(),
        code,
        message,
        fix: None,
    };
    let mut refusals: Vec<OpRefusal> = Vec::new();
    let mut failed_ids: std::collections::HashSet<String> = Default::default();
    fn record_refusal(
        refusals: &mut Vec<OpRefusal>,
        failed_ids: &mut std::collections::HashSet<String>,
        r: OpRefusal,
        op: &Value,
    ) {
        for id in created_ids(op) {
            failed_ids.insert(id);
        }
        refusals.push(r);
    }

    // A cut_out still being made is put off, not refused: the edit's other ops apply, and the
    // receipt's `deferred` names the cut_out and the ops that use what it makes. Only an edit
    // with nothing else to apply is refused.
    let mut waiting: Vec<Waiting> = Vec::new();
    let mut waiting_ids: std::collections::HashMap<String, usize> = Default::default();
    // Pieces of code that got new text, and those to remove, with each op's number: a later op may
    // still replace or delete a program that uses one, so both wait for the end of the edit.
    let mut new_pieces: Vec<(usize, String)> = Vec::new();
    let mut old_pieces: Vec<(usize, Value)> = Vec::new();
    let is_delete = |op: &Value| op.get("type").and_then(Value::as_str) == Some("delete_layer");
    let mut deleted_to = 0;
    let mut ahead = crate::ahead::Ahead::default();
    for (idx, op) in operations.iter().enumerate() {
        if idx < deleted_to {
            continue;
        }
        let op_type = op.get("type").and_then(Value::as_str).unwrap_or("");
        ahead.start(svc, &working_doc, operations, idx);
        // The number the agent used for this op, from 0, as a `fix` key counts them.
        let number = sources.get(idx).copied().unwrap_or(idx);
        // Rows written straight into `data` are saved as lists, so every op sees names only.
        // The pieces of code its programs use come along the same way.
        let kept = kino_ops::keep_rows(&mut working_doc, op)
            .and_then(|op| kino_ops::carry(working_doc.code_pieces.as_ref(), op));
        let op = match &kept {
            Ok(op) => op.as_ref(),
            Err(e) => {
                let refused = refuse("op_failed", number, op_type, e.to_string());
                record_refusal(&mut refusals, &mut failed_ids, refused, op);
                continue;
            }
        };
        // Layers deleted in a row go together: one may be read by another (a program's input, a
        // transition's other shot). When that fails, each is tried alone to name the one at fault.
        if is_delete(op) {
            let more = operations[idx..].iter().take_while(|op| is_delete(op));
            let run = &operations[idx..idx + more.count()];
            if run.len() > 1
                && let Ok(applied) = apply_operations(&working_doc, run, &op_ctx)
            {
                working_doc = applied.document;
                engine_ops_applied.extend(run.iter().cloned());
                let reports = applied.reports.into_iter();
                all_reports.extend(reports.filter_map(|r| serde_json::to_value(r).ok()));
                deleted_to = idx + run.len();
                continue;
            }
        }
        if referenced_ids(op).iter().any(|id| failed_ids.contains(*id)) {
            // Skip downstream ops referencing an earlier failed op to avoid cascade noise.
            for id in created_ids(op) {
                failed_ids.insert(id);
            }
            continue;
        }
        let pending = referenced_ids(op)
            .into_iter()
            .find_map(|id| waiting_ids.get(id).copied());
        if let Some(wait) = pending {
            waiting[wait].with.insert(number);
            for id in created_ids(op) {
                waiting_ids.insert(id, wait);
            }
            continue;
        }
        // Links to a sound (`behavior.audio`) are baked from its measured levels.
        if let Err(message) = Box::pin(crate::program_music::measure_followed_sounds(
            svc,
            &working_doc,
            std::slice::from_ref(op),
            &mut op_ctx.sound_levels,
        ))
        .await
        {
            record_refusal(
                &mut refusals,
                &mut failed_ids,
                refuse("op_failed", number, op_type, message),
                op,
            );
            continue;
        }
        if let Some((longer, note)) =
            crate::layer_span::longer_scene(&working_doc, &operations[idx..])
            && let Ok(applied) =
                apply_operations(&working_doc, std::slice::from_ref(&longer), &op_ctx)
        {
            working_doc = applied.document;
            engine_ops_applied.push(longer);
            block_notes.push(note);
        }
        // `update_layer {start, duration}` moves the layer in time first, then sets the rest.
        let rest;
        let op = match crate::layer_span::retime(&working_doc, op) {
            None => op,
            Some(retimed) => {
                let applied = retimed.and_then(|retimed| {
                    apply_operations(&working_doc, std::slice::from_ref(&retimed.times), &op_ctx)
                        .map(|applied| (retimed, applied))
                        .map_err(|e| e.to_string())
                });
                match applied {
                    Ok((retimed, applied)) => {
                        working_doc = applied.document;
                        engine_ops_applied.push(retimed.times);
                        block_notes.push(retimed.note);
                        let Some(more) = retimed.rest else {
                            continue;
                        };
                        rest = more;
                        &rest
                    }
                    Err(message) => {
                        record_refusal(
                            &mut refusals,
                            &mut failed_ids,
                            refuse("op_failed", number, op_type, message),
                            op,
                        );
                        continue;
                    }
                }
            }
        };
        if is_doc_op(op_type) || is_scene_op(op_type) {
            if op_type != "pick_variant" && font_registry.is_none() {
                let mut fonts = svc.base_fonts();
                let media = StageMedia::new(svc.media());
                media.register_fonts(&mut fonts, &working_doc);
                media.register_families(&mut fonts, picked_families(&working_doc, style_spec));
                font_registry = Some(fonts);
            }
            if op_type == "set_font"
                && op
                    .get("from")
                    .and_then(Value::as_str)
                    .is_some_and(|f| !f.trim().is_empty())
            {
                match crate::direction_lock::expand_set_font_from_dna(
                    svc,
                    &working_doc,
                    op,
                    state,
                    active_dna.as_ref(),
                    font_registry.as_ref(),
                ) {
                    Ok((concrete_ops, dna_note)) => {
                        block_notes.push(dna_note);
                        let mut had_err = false;
                        for concrete in concrete_ops {
                            let prepared = if let Some(fonts) = font_registry.as_mut() {
                                match crate::font_catalog::prepare_set_font(
                                    svc,
                                    &working_doc,
                                    &concrete,
                                    fonts,
                                    Some((number, resolver)),
                                )
                                .await
                                {
                                    Ok(Some(p)) => p,
                                    Ok(None) => concrete,
                                    Err(message) => {
                                        // Allow offline open-foundry family assignment to proceed
                                        // when font downloads are disabled or offline.
                                        if message.contains("download")
                                            || message.contains("offline")
                                            || message.contains("network")
                                            || message.contains("fetch")
                                        {
                                            concrete
                                        } else {
                                            record_refusal(
                                                &mut refusals,
                                                &mut failed_ids,
                                                refuse("op_failed", number, op_type, message),
                                                op,
                                            );
                                            had_err = true;
                                            break;
                                        }
                                    }
                                }
                            } else {
                                concrete
                            };
                            let applied =
                                expand_doc_op(&working_doc, &prepared, font_registry.as_ref())
                                    .and_then(|e| {
                                        apply_operations(&working_doc, &e.operations, &op_ctx)
                                            .map(|a| (e, a))
                                            .map_err(|err| err.to_string())
                                    });
                            match applied {
                                Ok((expanded, applied)) => {
                                    block_notes.extend(expanded.notes);
                                    working_doc = applied.document;
                                    engine_ops_applied.extend(expanded.operations);
                                    for r in applied.reports {
                                        if let Ok(v) = serde_json::to_value(r) {
                                            all_reports.push(v);
                                        }
                                    }
                                }
                                Err(message) => {
                                    record_refusal(
                                        &mut refusals,
                                        &mut failed_ids,
                                        refuse("op_failed", number, op_type, message),
                                        op,
                                    );
                                    had_err = true;
                                    break;
                                }
                            }
                        }
                        if had_err {
                            continue;
                        }
                    }
                    Err(message) => {
                        record_refusal(
                            &mut refusals,
                            &mut failed_ids,
                            refuse("op_failed", number, op_type, message),
                            op,
                        );
                    }
                }
                continue;
            }
            // variants {vary:"deck"} builds with the project's next decks, dealt here where the
            // agent state and the recent decks are at hand.
            // set_font with a family of kino's font catalog this app lacks fetches its face first.
            let fetched;
            let op = if op_type == "set_font"
                && let Some(fonts) = font_registry.as_mut()
            {
                match crate::font_catalog::prepare_set_font(
                    svc,
                    &working_doc,
                    op,
                    fonts,
                    Some((number, resolver)),
                )
                .await
                {
                    Ok(Some(prepared)) => {
                        fetched = prepared;
                        &fetched
                    }
                    Ok(None) => op,
                    Err(message) => {
                        record_refusal(
                            &mut refusals,
                            &mut failed_ids,
                            refuse("op_failed", number, op_type, message),
                            op,
                        );
                        continue;
                    }
                }
            } else {
                op
            };
            let dealt;
            let op = if op_type == "variants"
                && op.get("vary").and_then(Value::as_str) == Some("deck")
            {
                let count = op
                    .get("count")
                    .and_then(Value::as_u64)
                    .map_or(crate::scene_ops::MOST_DECKS, |n| {
                        (n as usize).min(crate::scene_ops::MOST_DECKS)
                    });
                let recent = svc
                    .agent_state()
                    .recent_decks(&working_doc.id, crate::deck_variant::RECENT_PROJECTS)
                    .await
                    .unwrap_or_default();
                let doc_value = serde_json::to_value(&working_doc).unwrap_or_default();
                let found = crate::deck_notes::deck_evidence(svc, &working_doc, &doc_value, state);
                let house = svc.house().others(&working_doc.id, Some(&working_doc.name));
                let decks = crate::deck_variant::next_decks_with_house(
                    &working_doc,
                    state,
                    &recent,
                    &house,
                    count,
                    (&found.facts, &found.evidence),
                );
                let mut with = op.clone();
                with["decks"] = json!(decks);
                dealt = with;
                &dealt
            } else {
                op
            };
            let expanded = match font_registry.as_ref().filter(|_| is_scene_op(op_type)) {
                Some(fonts) => SceneBuilder {
                    doc: &working_doc,
                    fonts,
                    library: svc.media(),
                    style: style_spec,
                    resolver,
                    look_told: &look_told,
                    records: &media_records,
                }
                .expand(op),
                None => (op_type == "pick_variant")
                    .then(|| {
                        let data_dir = &svc.config().data_dir;
                        crate::explore::picked(data_dir, &working_doc.id, &working_doc, op)
                    })
                    .flatten()
                    .unwrap_or_else(|| expand_doc_op(&working_doc, op, font_registry.as_ref())),
            };
            let applied = expanded.and_then(|e| {
                apply_operations(&working_doc, &e.operations, &op_ctx)
                    .map(|a| (e, a))
                    .map_err(|err| err.to_string())
            });
            match applied {
                Ok((expanded, applied)) => {
                    block_notes.extend(expanded.notes);
                    working_doc = applied.document;
                    engine_ops_applied.extend(expanded.operations);
                    for r in applied.reports {
                        if let Ok(v) = serde_json::to_value(r) {
                            all_reports.push(v);
                        }
                    }
                }
                Err(message) => record_refusal(
                    &mut refusals,
                    &mut failed_ids,
                    refuse("op_failed", number, op_type, message),
                    op,
                ),
            }
        } else if op_type == "borrow_rhythm" {
            match crate::borrow_rhythm::apply(svc, &working_doc, op, state) {
                Ok(borrowed) => {
                    block_notes.push(borrowed.note);
                    working_doc = borrowed.document;
                    engine_ops_applied.push(borrowed.op);
                    if !borrowed_refs.contains(&borrowed.ref_id) {
                        borrowed_refs.push(borrowed.ref_id);
                    }
                }
                Err(message) => record_refusal(
                    &mut refusals,
                    &mut failed_ids,
                    refuse("op_failed", number, op_type, message),
                    op,
                ),
            }
        } else if op_type == crate::footage_compose::OP {
            match Box::pin(crate::footage_compose::apply(svc, &working_doc, op)).await {
                Ok((reached, work)) => {
                    block_notes.extend(reached.notes);
                    working_doc = reached.document;
                    let mut clean_op = op.clone();
                    if let Some(obj) = clean_op.as_object_mut() {
                        obj.remove("_autoScene");
                    }
                    engine_ops_applied.push(clean_op);
                    if work.direction_dna.is_some() {
                        active_dna = work.direction_dna.clone();
                    }
                    footage = Some(work);
                }
                Err(message) => record_refusal(
                    &mut refusals,
                    &mut failed_ids,
                    refuse("op_failed", number, op_type, message),
                    op,
                ),
            }
        } else if op_type == "match_color"
            && op
                .get("toId")
                .or_else(|| op.get("to"))
                .and_then(Value::as_str)
                .is_some_and(crate::color_match::is_dna_target)
        {
            match crate::color_match::apply_with_state(
                svc,
                &working_doc,
                op,
                Some(state),
                active_dna.as_ref(),
            ) {
                Ok(reached) => {
                    block_notes.extend(reached.notes);
                    working_doc = reached.document;
                    engine_ops_applied.push(op.clone());
                }
                Err(message) => record_refusal(
                    &mut refusals,
                    &mut failed_ids,
                    refuse("op_failed", number, op_type, message),
                    op,
                ),
            }
        } else if crate::reach_ops::is_reach_op(op_type) {
            if font_registry.is_none() {
                let mut fonts = svc.base_fonts();
                StageMedia::new(svc.media()).register_fonts(&mut fonts, &working_doc);
                font_registry = Some(fonts);
            }
            match crate::reach_ops::apply(svc, &working_doc, op, font_registry.as_ref()).await {
                Ok(reached) => {
                    let mut applied = op.clone();
                    // Its files are named now: a later op may delete the layer.
                    if op_type == "credit"
                        && let Ok(files) = crate::manage::credited_files(svc, &working_doc, op)
                    {
                        applied =
                            json!({ "type": "credit", "credit": op["credit"], "media": files });
                    }
                    block_notes.extend(reached.notes);
                    working_doc = reached.document;
                    kino_ops::settle(&mut working_doc);
                    engine_ops_applied.push(applied);
                }
                // A cut-out a move asked for on its own is never put off.
                Err(message)
                    if op_type == "cut_out"
                        && crate::cutout_op::still_being_made(&message)
                        && op.get("optional") != Some(&json!(true))
                        && op.get("forMove").is_none_or(Value::is_null) =>
                {
                    for id in created_ids(op) {
                        waiting_ids.insert(id, waiting.len());
                    }
                    waiting.push(Waiting {
                        number,
                        message,
                        with: Default::default(),
                    });
                }
                Err(message) => record_refusal(
                    &mut refusals,
                    &mut failed_ids,
                    refuse("op_failed", number, op_type, message),
                    op,
                ),
            }
        } else if crate::layout_ops::is_layout_op(op_type) {
            // Layout ops measure text by its font, so the fonts load the first time one runs.
            if font_registry.is_none() {
                let mut fonts = svc.base_fonts();
                StageMedia::new(svc.media()).register_fonts(&mut fonts, &working_doc);
                font_registry = Some(fonts);
            }
            match crate::layout_ops::apply(&working_doc, op, font_registry.as_ref()) {
                Ok((document, notes)) => {
                    block_notes.extend(notes);
                    working_doc = document;
                    engine_ops_applied.push(op.clone());
                }
                Err(message) => record_refusal(
                    &mut refusals,
                    &mut failed_ids,
                    refuse("op_failed", number, op_type, message),
                    op,
                ),
            }
        } else if is_block_op(op_type) {
            let scene_id = op
                .get("sceneId")
                .and_then(Value::as_str)
                .unwrap_or(default_scene_id);
            match expand_block_op(&working_doc, scene_id, op, 0) {
                Ok(expanded) => {
                    block_notes.extend(expanded.notes);
                    if let Some(m) = expanded.metadata {
                        block_meta.push(m);
                    }
                    if !expanded.operations.is_empty() {
                        match apply_operations(&working_doc, &expanded.operations, &op_ctx) {
                            Ok(applied) => {
                                working_doc = applied.document;
                                engine_ops_applied.extend(expanded.operations);
                                for r in applied.reports {
                                    if let Ok(v) = serde_json::to_value(r) {
                                        all_reports.push(v);
                                    }
                                }
                            }
                            Err(e) => {
                                record_refusal(
                                    &mut refusals,
                                    &mut failed_ids,
                                    refuse("op_failed", number, op_type, e.to_string()),
                                    op,
                                );
                            }
                        }
                    }
                }
                Err(msg) => record_refusal(
                    &mut refusals,
                    &mut failed_ids,
                    refuse("block_failed", number, op_type, msg),
                    op,
                ),
            }
        } else if op_type == "place_sounds" && crate::place_sounds::is_dna_op(op) {
            match Box::pin(crate::place_sounds::apply_from_dna(
                svc,
                &working_doc,
                op,
                state,
                active_dna.as_ref(),
            ))
            .await
            {
                Ok(reached) => {
                    block_notes.extend(reached.notes);
                    working_doc = reached.document;
                    engine_ops_applied.push(op.clone());
                }
                Err(message) => record_refusal(
                    &mut refusals,
                    &mut failed_ids,
                    refuse("op_failed", number, op_type, message),
                    op,
                ),
            }
        } else {
            // place_sounds in the agent's form makes room in the mix for its new effects after.
            let room = op_type == "place_sounds" && crate::place_sounds::needs_resolving(op);
            // detect_beats and fit_music measure the layer's sound first, as the document stands.
            let measured;
            let op = if crate::audio_measure::needs_measuring(op_type) {
                match Box::pin(crate::audio_measure::prepare(
                    svc,
                    &working_doc,
                    op,
                    style_spec,
                ))
                .await
                {
                    Ok(prepared) => {
                        measured = prepared;
                        &measured
                    }
                    Err(message) => {
                        record_refusal(
                            &mut refusals,
                            &mut failed_ids,
                            refuse("op_failed", number, op_type, message),
                            op,
                        );
                        continue;
                    }
                }
            } else if crate::speech_measure::needs_measuring(op) {
                // The speech and mix ops: the voice's transcript, levels, beats, shots or match.
                let mut sent = op.as_object().cloned().unwrap_or_default();
                if let Some(note) = Box::pin(crate::speech_measure::caption_face(
                    svc,
                    &working_doc,
                    &mut sent,
                    state.brief.as_ref(),
                ))
                .await
                {
                    block_notes.push(note);
                }
                match Box::pin(crate::speech_measure::prepare(
                    svc,
                    &working_doc,
                    &Value::Object(sent),
                    state.brief.as_ref(),
                ))
                .await
                {
                    Ok(mut prepared) => {
                        if let Some(Value::String(note)) = prepared
                            .as_object_mut()
                            .and_then(|op| op.remove(crate::place_sounds::LEFT_OUT))
                        {
                            block_notes.push(note);
                        }
                        measured = prepared;
                        &measured
                    }
                    Err(message) => {
                        record_refusal(
                            &mut refusals,
                            &mut failed_ids,
                            refuse("op_failed", number, op_type, message),
                            op,
                        );
                        continue;
                    }
                }
            } else {
                op
            };
            let before = room
                .then(|| {
                    let id = op.get("sceneId").and_then(Value::as_str)?;
                    working_doc.scenes.iter().find(|s| s.id == id).cloned()
                })
                .flatten();
            // keep_line measures the line it leveled in the mix after (`capKeptLinePeak`).
            let kept_before = (op_type == "keep_line").then(|| working_doc.clone());
            // Outlining reads the letters' shapes, so it gets the faces the renderer draws with.
            let applied = if op_type == "outline_text" {
                let mut fonts = svc.base_fonts();
                StageMedia::new(svc.media()).register_fonts(&mut fonts, &working_doc);
                let context = OperationContext {
                    fonts: Some(&fonts),
                    ..Default::default()
                };
                apply_operations(&working_doc, std::slice::from_ref(op), &context)
            } else if op_type == "set_code" {
                let context = OperationContext {
                    programs_later: true,
                    ..Default::default()
                };
                let applied = apply_operations(&working_doc, std::slice::from_ref(op), &context);
                if applied.is_ok() {
                    let name = op["name"].as_str().unwrap_or_default();
                    new_pieces.push((number, name.to_string()));
                } else if op["code"].is_null() && idx + 1 < operations.len() {
                    old_pieces.push((number, op.clone()));
                    continue;
                }
                applied
            } else if needs_text_size(op) {
                // New text gets a box of its words' size, so what is placed by it clears it.
                let fonts = font_registry.get_or_insert_with(|| {
                    let mut fonts = svc.base_fonts();
                    StageMedia::new(svc.media()).register_fonts(&mut fonts, &working_doc);
                    fonts
                });
                let context = OperationContext {
                    fonts: Some(fonts),
                    ..Default::default()
                };
                apply_operations(&working_doc, std::slice::from_ref(op), &context)
            } else {
                apply_operations(&working_doc, std::slice::from_ref(op), &op_ctx)
            };
            match applied {
                Ok(applied) => {
                    working_doc = applied.document;
                    engine_ops_applied.push(op.clone());
                    let mut reports: Vec<Value> = applied
                        .reports
                        .into_iter()
                        .filter_map(|r| serde_json::to_value(r).ok())
                        .collect();
                    if let Some(before) = before {
                        Box::pin(crate::mix_peaks::make_room(
                            svc,
                            &mut working_doc,
                            &before,
                            reports.last_mut(),
                        ))
                        .await;
                    }
                    if let Some(before) = kept_before {
                        Box::pin(crate::line_peak::cap_kept_line(
                            svc,
                            &before,
                            &mut working_doc,
                            op,
                            reports.last_mut(),
                        ))
                        .await;
                    }
                    all_reports.extend(reports);
                }
                Err(e) => record_refusal(
                    &mut refusals,
                    &mut failed_ids,
                    refuse("op_failed", number, op_type, e.to_string()),
                    op,
                ),
            }
        }
    }
    for (number, op) in &old_pieces {
        if !refusals.is_empty() {
            break;
        }
        match apply_operations(&working_doc, std::slice::from_ref(op), &op_ctx) {
            Ok(applied) => {
                working_doc = applied.document;
                engine_ops_applied.push(op.clone());
            }
            Err(e) => refusals.push(refuse("op_failed", *number, "set_code", e.to_string())),
        }
    }
    if refusals.is_empty()
        && let Some((last, _)) = new_pieces.last()
        && let Err(e) = kino_ops::check_programs(doc, &working_doc)
    {
        let said = e.to_string();
        let named = |(_, name): &&(usize, String)| said.contains(&format!("piece {name},"));
        let number = new_pieces.iter().rev().find(named).map_or(last, |(n, _)| n);
        let message =
            format!("{said}. A later op of this edit may give that layer its new program");
        refusals.push(refuse("op_failed", *number, "set_code", message));
    }
    if refusals.is_empty() {
        refusals.extend(unseen_programs(&working_doc, operations, sources));
    }
    if refusals.is_empty() {
        match Box::pin(crate::cutout_op::grow(svc, &mut working_doc)).await {
            Ok(notes) => block_notes.extend(notes),
            Err((layer, message)) => {
                let idx = operations
                    .iter()
                    .position(|op| referenced_ids(op).contains(&layer.as_str()))
                    .unwrap_or(operations.len().saturating_sub(1));
                let op_type = operations.get(idx).and_then(|op| op["type"].as_str());
                refusals.push(OpRefusal {
                    fix: Some(Box::new(json!({}))),
                    ..refuse(
                        "op_failed",
                        sources.get(idx).copied().unwrap_or(idx),
                        op_type.unwrap_or("edit"),
                        message,
                    )
                });
            }
        }
    }
    if !refusals.is_empty() {
        return Err(refusals);
    }
    block_notes.extend(kino_ops::rewritten(doc, &working_doc));
    block_notes.extend(crate::sound_code::follow_lists(svc, doc, &mut working_doc).await);
    // Nothing else to apply: refused as before, with the cut-out's answer.
    let put: std::collections::BTreeSet<usize> = waiting
        .iter()
        .flat_map(|wait| std::iter::once(wait.number).chain(wait.with.iter().copied()))
        .collect();
    if let Some(first) = waiting.first()
        && (0..operations.len()).all(|idx| put.contains(&sources.get(idx).copied().unwrap_or(idx)))
    {
        // The same edit sent again is the fix, so `next` sends it as it was.
        return Err(vec![OpRefusal {
            fix: Some(Box::new(json!({}))),
            ..refuse("op_failed", first.number, "cut_out", first.message.clone())
        }]);
    }
    let deferred = waiting
        .into_iter()
        .map(|wait| {
            let ops = std::iter::once(wait.number).chain(wait.with).collect();
            (ops, wait.message)
        })
        .collect();
    // Characters no face here draws, in text this edit set, fetch a public fallback face
    // (`ensureFallbackFonts`). The fonts are read for it only when that text goes past ASCII.
    let references = crate::glyph_fallback::changed_references(doc, &working_doc);
    if !references.is_empty()
        && (font_registry.is_some() || references.iter().any(|(text, _)| !text.is_ascii()))
    {
        let fonts = font_registry.get_or_insert_with(|| {
            let mut fonts = svc.base_fonts();
            StageMedia::new(svc.media()).register_fonts(&mut fonts, &working_doc);
            fonts
        });
        Box::pin(crate::glyph_fallback::ensure(svc, &references, fonts)).await;
    }
    block_notes.extend(Box::pin(crate::program_music::notes(svc, doc, &working_doc)).await);
    crate::layer_span::drop_end_hides(doc, &mut working_doc);
    block_notes.extend(crate::moment::early_ends(doc, &working_doc));
    block_notes.extend(crate::moment::missed(doc, &working_doc));
    block_notes.extend(crate::moment::quiet_program(doc, &working_doc));
    Ok(AppliedOps {
        document: working_doc,
        engine_ops: engine_ops_applied,
        notes: block_notes,
        meta: block_meta,
        reports: all_reports,
        borrowed_refs,
        footage,
        deferred,
    })
}

/// A scene still on the default white whose first picture is a full-frame video, from its start,
/// goes black behind it, so a fade in comes from black. A background someone set stays.
fn black_behind_first_footage(
    before: &kino_schema::Document,
    after: &mut kino_schema::Document,
) -> Vec<String> {
    use kino_schema::{LayerType, Paint};
    let white = Paint::Solid("#ffffff".to_string());
    let visual = |scene: &&kino_schema::Scene| {
        scene
            .layers
            .iter()
            .any(|l| l.layer_type != LayerType::Audio)
    };
    let mut notes = Vec::new();
    for scene in &mut after.scenes {
        let was = before.scenes.iter().find(|s| s.id == scene.id);
        if was.as_ref().is_some_and(visual)
            || was.is_some_and(|s| s.background != white)
            || scene.background != white
            || !scene.background_animations.is_empty()
        {
            continue;
        }
        let footage = scene
            .layers
            .iter()
            .find(|l| l.layer_type != LayerType::Audio);
        if footage.is_some_and(|l| {
            l.layer_type == LayerType::Video
                && l.media_start <= 0.01
                && l.x <= 0.5
                && l.y <= 0.5
                && l.x + l.width >= scene.width - 0.5
                && l.y + l.height >= scene.height - 0.5
        }) {
            scene.background = Paint::Solid("#000000".to_string());
            notes.push(format!(
                "{}: background #ffffff -> #000000 behind its first full-frame video, so a fade comes from black (update_scene background sets another)",
                scene.name
            ));
        }
    }
    notes
}

/// Execute the `edit` verb.
pub async fn handle_edit(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    // Support `retry: "E1"` (or `retryId: "E1"`) by loading the cached refused payload.
    let mut retry_note: Option<String> = None;
    let effective_input: Value = if let Some(retry_id) = input
        .get("retry")
        .or_else(|| input.get("retryId"))
        .and_then(Value::as_str)
    {
        let key = retry_id.trim().to_ascii_uppercase();
        let kept = read_refused_edits(svc)
            .into_iter()
            .find(|entry| entry["code"] == key.as_str());
        let Some(entry) = kept else {
            return Err(AgentError::NotFound(format!(
                "No refused edit \"{retry_id}\" to send again (they are kept {REFUSED_KEPT_MINUTES} minutes). Send the operations directly."
            )));
        };
        check_retry_entry(svc, &entry, &key, input, caller)?;
        let mut merged = entry.get("input").cloned().unwrap_or_else(|| json!({}));
        let has_fix = input.get("fix").is_some();
        if let (Some(base), Some(patch)) = (merged.as_object_mut(), input.as_object()) {
            for (k, v) in patch {
                // With a fix, new ops are added after the saved ones; without, they replace them.
                let kept = ["retry", "retryId", "fix"].contains(&k.as_str())
                    || (has_fix && ["ops", "operations", "op", "type"].contains(&k.as_str()));
                if !kept {
                    base.insert(k.clone(), v.clone());
                }
            }
        }
        if has_fix {
            let saved = extract_raw_ops(&merged)?;
            let extra: Vec<Value> = match input
                .get("ops")
                .or_else(|| input.get("operations"))
                .and_then(Value::as_array)
            {
                Some(list) => list.clone(),
                None => input
                    .get("op")
                    .filter(|op| op.is_object())
                    .cloned()
                    .into_iter()
                    .collect(),
            };
            let (fixed, summary) = if sent_whole_again(&saved, &extra) {
                let said = format!("{key}: took ops as the whole edit sent again, without fix");
                (extra, said)
            } else {
                apply_fix(&saved, input.get("fix"), extra, &key)?
            };
            if let Some(base) = merged.as_object_mut() {
                for stale in ["operations", "op", "type"] {
                    base.remove(stale);
                }
                base.insert("ops".to_string(), Value::Array(fixed));
            }
            retry_note = Some(summary);
        }
        merged
    } else if input.get("fix").is_some() {
        return Err(AgentError::InvalidInput(
            "fix goes with retry, the code of a refused edit (such as E1).".to_string(),
        ));
    } else {
        input.clone()
    };

    let project_id = resolve_project_id(svc, &effective_input, caller)?;
    let effective_input =
        crate::idea_sheet::with_picked_ops(&svc.config().data_dir, &project_id, effective_input);
    let entry = svc
        .store()
        .get_project(&project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;

    let dry_run = effective_input
        .get("dryRun")
        .or_else(|| effective_input.get("dry_run"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let receipt_id = effective_input
        .get("receiptId")
        .or_else(|| effective_input.get("requestId"))
        .or_else(|| effective_input.get("request_id"))
        .and_then(Value::as_str)
        .map(String::from);
    let expected_rev = effective_input
        .get("baseRev")
        .or_else(|| effective_input.get("revision"))
        .or_else(|| effective_input.get("rev"))
        .and_then(Value::as_u64)
        .unwrap_or(entry.revision);

    let raw_ops = extract_raw_ops(&effective_input)?;
    let state = svc.agent_state().read(&project_id).await?;
    let base_codes = assign_codes(&state.codes, &entry.document, &Default::default());
    let mut resolver = RefResolver::new(&entry.document, &base_codes);

    // Route DNA transfer forms (`compose {from:"dna"}` and `color_match {to:"dna"|"yt:..."}`)
    // onto existing op names before translation so zero new top-level op names are added.
    let mut normalized_raw_ops: Vec<Value> = Vec::with_capacity(raw_ops.len());
    for raw in &raw_ops {
        let Some(mut obj) = raw.as_object().cloned() else {
            normalized_raw_ops.push(raw.clone());
            continue;
        };
        let op_name = obj
            .get("op")
            .or_else(|| obj.get("type"))
            .and_then(Value::as_str)
            .unwrap_or("");
        if op_name == "compose"
            && obj
                .get("from")
                .and_then(Value::as_str)
                .is_some_and(|f| f.eq_ignore_ascii_case("dna"))
        {
            if let Err(message) =
                crate::footage_compose::prepare_dna(&mut obj, &entry.document, &mut resolver)
            {
                let retry_code = cache_refused_edit(svc, &project_id, effective_input).await;
                return Ok(refusal(&retry_code, "bad_op", 0, "compose", &message));
            }
            normalized_raw_ops.push(Value::Object(obj));
        } else if op_name == "color_match" {
            obj.remove("op");
            obj.insert("type".to_string(), json!("match_color"));
            normalized_raw_ops.push(Value::Object(obj));
        } else {
            normalized_raw_ops.push(raw.clone());
        }
    }

    let default_scene_id = effective_input
        .get("scene")
        .or_else(|| effective_input.get("sceneId"))
        .and_then(Value::as_str)
        .and_then(|s| resolver.resolve(s, RefKind::Scene).ok())
        .or_else(|| {
            state
                .extra
                .get("focus")
                .and_then(Value::as_str)
                .filter(|fid| entry.document.scenes.iter().any(|s| s.id == *fid))
                .map(String::from)
        })
        .or_else(|| crate::scene_ops::default_scene(&entry.document).map(|s| s.id.clone()))
        .unwrap_or_default();

    crate::reach_ops::read_sources(svc, &entry.document, &mut normalized_raw_ops).await;
    for (index, op) in normalized_raw_ops.iter_mut().enumerate() {
        if let Err(why) = crate::program_models::resolve_models(svc.media(), &base_codes, op) {
            let name = op.get("op").or_else(|| op.get("type"));
            let name = name.and_then(Value::as_str).unwrap_or("edit").to_string();
            let retry_code = cache_refused_edit(svc, &project_id, effective_input).await;
            return Ok(refusal(&retry_code, "bad_op", index, &name, &why));
        }
    }
    let given_scene = (effective_input.get("scene")).or_else(|| effective_input.get("sceneId"));
    resolver.look_in((given_scene.is_some()).then(|| default_scene_id.clone()));

    // 1. Translate ergonomic agent ops + collect ALL batch validation errors before refusing.
    let translated = match translate_operations_all(
        &entry.document,
        &mut resolver,
        &default_scene_id,
        &normalized_raw_ops,
    ) {
        Ok(t) => t,
        Err(errors) => {
            let retry_code = cache_refused_edit(svc, &project_id, effective_input).await;
            let first = &errors[0];
            let mut fix_map = serde_json::Map::new();
            for err in &errors {
                if let Some(patch) = &err.suggested_fix
                    && !patch.as_object().is_some_and(serde_json::Map::is_empty)
                {
                    fix_map
                        .entry(err.index.to_string())
                        .or_insert_with(|| patch.clone());
                }
            }
            let next = if !fix_map.is_empty() {
                retry_next_with_fix(&retry_code, fix_map)
            } else if let Some(op_name) = first
                .op_type
                .as_deref()
                .filter(|op| kino_ops::ENGINE_OPERATION_TYPES.contains(op))
            {
                format!("library {}", json!({ "topic": "op", "name": op_name }))
            } else {
                "status {}".to_string()
            };
            let text = errors
                .iter()
                .map(|e| e.to_string())
                .collect::<Vec<_>>()
                .join("; ");
            let mut resp = ToolResponse::error("bad_op", format!("{text} (retryId: {retry_code})"))
                .with_exit_code(2)
                .with_next(next);
            if let Some(obj) = resp.data.as_object_mut() {
                obj.insert("opIndex".to_string(), json!(first.index));
                obj.insert("opType".to_string(), json!(first.op_type));
                obj.insert("fix".to_string(), json!(first.fix_hint));
                obj.insert("suggestions".to_string(), json!(first.suggestions));
                obj.insert("example".to_string(), json!(first.example));
                obj.insert("retryId".to_string(), json!(retry_code));
                obj.insert(
                    "errors".to_string(),
                    Value::Array(
                        errors
                            .iter()
                            .map(|e| {
                                json!({
                                    "opIndex": e.index,
                                    "opType": e.op_type,
                                    "message": e.message,
                                    "fix": e.fix_hint,
                                    "suggestions": e.suggestions,
                                    "example": e.example,
                                    "suggestedFix": e.suggested_fix,
                                })
                            })
                            .collect(),
                    ),
                );
            }
            return Ok(resp);
        }
    };

    // A video layer that plays a screen recording kino made keeps its pointer, clicks and keys
    // (layer.recording, from <media id>.recording.json), so the screen-recording move can use them.
    let mut translated = translated;
    for op in &mut translated.operations {
        let kind = op
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let video =
            kind == "add_layer" && op.get("layerType").and_then(Value::as_str) == Some("video");
        if !(video || kind == "update_layer") {
            continue;
        }
        let Some(props) = op.get_mut("properties").and_then(Value::as_object_mut) else {
            continue;
        };
        let Some(src) = props.get("src").and_then(Value::as_str) else {
            continue;
        };
        let kept = kino_ops::components::media_id_from_source(src)
            .and_then(|id| crate::recorder::recording_for(svc, &id));
        match kept {
            Some(recording) => {
                props.insert("recording".into(), recording);
            }
            None if kind == "update_layer" => {
                props.insert("recording".into(), Value::Null);
            }
            None => {}
        }
    }

    // 2. Apply operations sequentially, expanding any high-level block ops against the live doc.
    let applied = match Box::pin(apply_agent_ops_all(
        svc,
        &entry.document,
        &resolver,
        &state,
        &default_scene_id,
        &translated.operations,
        &translated.sources,
    ))
    .await
    {
        Ok(applied) => applied,
        Err(refusals) => {
            let retry_code = cache_refused_edit(svc, &project_id, effective_input).await;
            return Ok(batch_refusal(&retry_code, &refusals));
        }
    };
    let AppliedOps {
        document: mut working_doc,
        engine_ops: mut engine_ops_applied,
        notes: mut block_notes,
        meta: block_meta,
        reports: all_reports,
        borrowed_refs,
        footage,
        deferred,
    } = applied;
    // cut_outs put off: why, and the call that sends them and the ops that use them again.
    let (deferred_shown, deferred_ops) = deferred_receipt(&deferred);
    let deferred_call = (!deferred_ops.is_empty()).then(|| {
        let ops: Vec<&Value> = deferred_ops
            .iter()
            .filter_map(|index| raw_ops.get(*index))
            .collect();
        format!("edit {}", json!({ "ops": ops }))
    });

    block_notes.extend(translated.notes.iter().cloned());
    block_notes.extend(crate::waiver_ops::carry_waivers(
        &entry.document,
        &mut working_doc,
        &base_codes,
        &translated.reserved_codes,
    ));
    block_notes.extend(crate::op_fields::ignored_properties(
        &working_doc,
        &translated.operations,
    ));
    block_notes.extend(kino_ops::empty_inputs(&entry.document, &working_doc));
    // A face this edit named that is not loaded: the face drawn now and the one call that loads
    // it, said here rather than first at the render; a face held here, or one kino's font catalog
    // has at exactly that weight, is set at once (`faceAtCallNotes`).
    if crate::face_at_call::text_faces_changed(&entry.document, &working_doc) {
        let codes = assign_codes(&base_codes, &working_doc, &translated.reserved_codes);
        let (notes, patches) =
            crate::face_at_call::face_at_call_notes(svc, &entry.document, &working_doc, &codes)
                .await;
        if !patches.is_empty()
            && let Ok(applied) =
                apply_operations(&working_doc, &patches, &OperationContext::default())
        {
            working_doc = applied.document;
            engine_ops_applied.extend(patches);
        }
        block_notes.extend(notes);
    }
    block_notes.extend(crate::text_wrap::notes(
        &entry.document,
        &working_doc,
        || {
            let mut fonts = svc.base_fonts();
            StageMedia::new(svc.media()).register_fonts(&mut fonts, &working_doc);
            fonts
        },
    ));

    // Only layers the edit placed itself: a recipe's are tuned already.
    let placed: Vec<String> = translated
        .operations
        .iter()
        .filter(|op| {
            matches!(
                op["type"].as_str(),
                Some("add_layer" | "update_layer" | "update_layers" | "place")
            )
        })
        .flat_map(|op| {
            let named = referenced_ids(op).into_iter().map(str::to_string);
            named.chain(created_ids(op)).collect::<Vec<_>>()
        })
        .collect();
    block_notes.extend(crate::snap::near_misses(
        &entry.document,
        &working_doc,
        &placed,
        || {
            let mut fonts = svc.base_fonts();
            StageMedia::new(svc.media()).register_fonts(&mut fonts, &working_doc);
            fonts
        },
    ));

    if let Some(note) = retry_note {
        block_notes.insert(0, note);
    }
    block_notes.extend(black_behind_first_footage(
        &entry.document,
        &mut working_doc,
    ));

    // compose {footage}: check fixes the new edit before it is saved, in this same revision
    // (`finishFootage`); a dry run shows the whole plan in words and builds nothing more.
    let mut finished = Value::Null;
    // The order and board gates decide on the built edit before its finishing check renders it,
    // and again once the edit is worked out (`refuseUnbuilt`).
    let settings = svc.dashboard_state().settings();
    let picture = crate::order::ProjectFiles {
        svc,
        project_id: &project_id,
    };
    let unbuilt = |after: &kino_schema::Document| {
        crate::order::refuse_unbuilt(&state, &settings, caller, &entry.document, after, &picture)
    };
    block_notes.extend(crate::order::order_reminder(
        &state,
        &settings,
        caller,
        &entry.document,
        &working_doc,
        &picture,
    ));
    if let Some(work) = footage.as_ref().filter(|w| !dry_run && !w.skip_finish) {
        if let Some(refused) = unbuilt(&working_doc) {
            return Ok(refused);
        }
        match Box::pin(crate::footage_compose::finish(
            svc,
            working_doc.clone(),
            work,
            &base_codes,
            8,
        ))
        .await
        {
            Ok((document, report)) => {
                working_doc = document;
                finished = report;
            }
            Err(message) => {
                let retry_code = cache_refused_edit(svc, &project_id, effective_input).await;
                return Ok(refusal(
                    &retry_code,
                    "op_failed",
                    0,
                    crate::footage_compose::OP,
                    &message,
                ));
            }
        }
    }
    let created_scene_id = footage.as_ref().and_then(|w| w.created_scene_id.clone());
    let saved_direction_dna = footage.as_ref().and_then(|w| w.direction_dna.clone());
    let plan = footage.map(|work| {
        let shown = if dry_run { work.plan.len() } else { 2 };
        work.plan.into_iter().take(shown).collect::<Vec<_>>()
    });
    if let Some(refused) = unbuilt(&working_doc) {
        return Ok(refused);
    }
    // How much a scene repeats itself, when this edit added, removed or moved a shot (a fact,
    // never a finding), said only when the edit is narrow so a small edit's answer stays small.
    for scene in &working_doc.scenes {
        let was = entry.document.scenes.iter().find(|s| s.id == scene.id);
        if kino_quality::shots_changed(was, scene) {
            let variety =
                crate::footage_scans::variety_line_for(svc, &working_doc, &state, scene, true);
            if !variety.is_empty() {
                block_notes.push(variety);
            }
        }
    }

    // Removing a scene (delete_scene, or bulk_create deleteMissing) needs the person's approval
    // (D3). The approval keeps the scene ids, so an allowed edit that would then remove another
    // scene asks again.
    let removed: Vec<&kino_schema::Scene> = entry
        .document
        .scenes
        .iter()
        .filter(|scene| !working_doc.scenes.iter().any(|kept| kept.id == scene.id))
        .collect();
    if !dry_run && !removed.is_empty() {
        let names: Vec<String> = removed
            .iter()
            .map(|scene| {
                format!(
                    "{} ('{}')",
                    crate::refs::ref_name(&scene.id, &base_codes),
                    scene.name
                )
            })
            .collect();
        let scene_names: Vec<&str> = removed.iter().map(|scene| scene.name.as_str()).collect();
        let more = names.len().saturating_sub(8);
        let summary = format!(
            "Delete {} scene{}? {}{}",
            removed.len(),
            if removed.len() == 1 { "" } else { "s" },
            names.iter().take(8).cloned().collect::<Vec<_>>().join(", "),
            if more > 0 {
                format!(", and {more} more")
            } else {
                String::new()
            }
        );
        let targets = removed.iter().map(|scene| scene.id.clone()).collect();
        if let Some(waiting) = crate::approvals::approval_for(
            svc,
            caller,
            vec![
                crate::approvals::ask("delete-scene", summary, Some(targets))
                    .with_facts(json!({ "sceneNames": scene_names })),
            ],
            Some(&project_id),
            crate::types::ToolVerb::Edit,
            &effective_input,
            None,
        )
        .await?
        {
            return Ok(waiting);
        }
    }

    // An agent edit that removes a layer an always note keeps is stopped for the person.
    if let Some(refused) = crate::notes::kept_layers_check(
        svc,
        caller,
        &project_id,
        &state.notes,
        &entry.document,
        &working_doc,
        &base_codes,
        dry_run,
    )
    .await?
    {
        return Ok(refused);
    }

    // 3. Dry-run returns preview diff without writing store.json or agent_state.
    if dry_run {
        let preview_codes = assign_codes(&base_codes, &working_doc, &translated.reserved_codes);
        let diff = summarize_diff(&entry.document, &working_doc, &preview_codes);
        let mut text = format!(
            "dry-run ok: {} op(s) validated on {} (rev {}). No changes saved.",
            translated.operations.len(),
            project_id,
            entry.revision
        );
        if !block_notes.is_empty() {
            text.push_str(&format!("\nit would say: {}", block_notes.join("; ")));
        }
        if let Some(plan) = &plan {
            text.push_str(&format!("\nplan:\n  {}", plan.join("\n  ")));
        }
        let mut data = json!({
            "project": project_id,
            "rev": entry.revision,
            "dryRun": true,
            "opsCount": engine_ops_applied.len(),
            "fixed": translated.fixes,
            "notes": block_notes,
            "diff": diff,
        });
        if let Some(plan) = plan {
            data["plan"] = json!(plan);
        }
        return Ok(ToolResponse::ok(data, text));
    }

    // A credit belongs to its file, not to the video: only credits make no new revision.
    let credits: Vec<Value> = (engine_ops_applied.iter())
        .filter(|op| op["type"] == "credit")
        .cloned()
        .collect();
    if !credits.is_empty() && credits.len() == engine_ops_applied.len() {
        for op in &credits {
            crate::manage::keep_credit(svc, &working_doc, op).await?;
        }
        return Ok(ToolResponse::ok(
            json!({ "project": project_id, "rev": entry.revision, "notes": block_notes }),
            format!(
                "{} (still rev {}; the next render's credits file lists it)",
                block_notes.join("; "),
                entry.revision
            ),
        ));
    }

    // 4. Enforce crew locks on changed parts (exclusive lock conflict check).
    let holder = caller
        .agent_name
        .as_deref()
        .or(caller.agent_id.as_deref())
        .unwrap_or("Agent");
    let touched_parts = changed_parts_documents(&entry.document, &working_doc);
    if !touched_parts.is_empty()
        && let ClaimResult::Waiting { message, .. } =
            svc.crew()
                .claim_locks(&project_id, holder, &touched_parts, LockMode::Soft)
    {
        return Err(AgentError::Locked(message));
    }

    // 5. Commit atomically to `store.json` with 3-way merge + optional idempotent receiptId.
    let mut update_opts = UpdateProjectOptions::with_ops_merge();
    if let Some(ref req_id) = receipt_id {
        let req = create_operation_request(
            Some(req_id.as_str()),
            "owner",
            expected_rev,
            &Value::Array(engine_ops_applied.clone()),
        )?;
        update_opts.request = req;
    }

    let updated = svc
        .store()
        .update_project(&project_id, working_doc, expected_rev, update_opts)
        .await?;

    let final_doc = &updated.entry.document;
    let new_rev = updated.entry.revision;
    for op in &credits {
        crate::manage::keep_credit(svc, final_doc, op).await?;
    }
    let new_codes = assign_codes(&base_codes, final_doc, &translated.reserved_codes);
    let diff = summarize_diff(&entry.document, final_doc, &new_codes);

    // 6. Persist updated codes, turn edit entry, and settle approved storyboard in ONE state write.
    let now_ms = Utc::now().timestamp_millis();
    let building = crate::order::builds_something(&entry.document, final_doc).is_some();
    let board_diff = svc
        .agent_state()
        .update(&project_id, |draft| {
            crate::references::note_first_build(draft, building, new_rev);
            draft.codes = new_codes.clone();
            if let Some(focused) = &created_scene_id {
                draft.extra.insert("focus".into(), json!(focused));
            }
            if let Some(dna) = &saved_direction_dna
                && let Ok(val) = serde_json::to_value(dna)
            {
                draft.extra.insert("directionDna".into(), val);
            }
            let turn = current_turn(draft, now_ms);
            turn.edits.push(json!({
                "before": entry.revision,
                "after": new_rev,
                "ops": engine_ops_applied.len(),
                "at": Utc::now().to_rfc3339(),
                "layers": touched_layer_ids(&entry.document, final_doc),
            }));
            crate::references::save_ids(draft, &borrowed_refs);
            settle_board(draft, &entry.document, final_doc, new_rev)
        })
        .await?;

    let mut summary_parts = vec![format!(
        "rev {} -> {} ({} op(s))",
        entry.revision,
        new_rev,
        engine_ops_applied.len().max(translated.operations.len())
    )];
    let (receipt_codes, receipt_text) =
        summarize_receipt_codes(&entry.document, final_doc, &new_codes);
    if !receipt_text.is_empty() {
        summary_parts.push(receipt_text);
    }
    let check_delta = compute_check_delta(
        svc,
        &project_id,
        entry.revision,
        &entry.document,
        new_rev,
        final_doc,
        &state,
    );
    let new_blocking = check_delta
        .as_ref()
        .and_then(|d| d["newFindings"].as_u64())
        .unwrap_or(0);
    let after_errors = check_delta
        .as_ref()
        .and_then(|d| d["errors"].as_u64())
        .unwrap_or(0);
    if let Some(cd) = &check_delta
        && let Some(line) = cd["summary"].as_str()
        && !line.is_empty()
    {
        summary_parts.push(line.to_string());
    }
    if updated.merged == Some(true) {
        let c = updated.conflicts.as_ref().map(|v| v.len()).unwrap_or(0);
        summary_parts.push(format!("merged ({c} conflict(s))"));
    }
    if !translated.fixes.is_empty() {
        summary_parts.push(format!("fixed: {}", translated.fixes.join("; ")));
    }
    block_notes.extend(crate::waiver_ops::idle_waivers(
        svc,
        (&project_id, new_rev),
        final_doc,
        &state,
        &new_codes,
        &engine_ops_applied,
    ));
    if !block_notes.is_empty() {
        summary_parts.push(block_notes.join("; "));
    }
    // The approval this change lapsed, or that stands again: its reasons and what to do.
    if let Some(next) = board_diff.as_ref().and_then(|bd| bd["next"].as_str()) {
        let lapsed: Vec<&str> = board_diff.as_ref().map_or(Vec::new(), |bd| {
            bd["lapsed"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect()
        });
        summary_parts.push(if lapsed.is_empty() {
            format!("board: {next}")
        } else {
            format!("board lapsed ({}): {next}", lapsed.join("; "))
        });
    }

    if let Some(plan) = &plan {
        summary_parts.push(format!("plan: {}", plan.join("; ")));
    }
    if !finished.is_null() {
        let count = |key: &str| finished[key].as_u64().unwrap_or(0);
        let mut said = format!(
            "finished: {} error(s), {} warning(s), {} fixed",
            count("errors"),
            count("warnings"),
            count("fixed")
        );
        if let Some(matched) = finished["matched"].as_str() {
            said = format!("{said}; {matched}");
        }
        if let Some(left) = finished["left"].as_array() {
            let lines: Vec<&str> = left.iter().filter_map(Value::as_str).collect();
            said = format!("{said}; left: {}", lines.join("; "));
        }
        summary_parts.push(said);
    }
    for shown in &deferred_shown {
        summary_parts.push(format!(
            "deferred {}: {}",
            shown["ops"],
            shown["why"].as_str().unwrap_or("")
        ));
    }
    let next_call = deferred_call.unwrap_or_else(|| {
        if let Some(fin_next) = finished["next"]
            .as_str()
            .filter(|s| !s.is_empty() && !s.contains(" or "))
        {
            fin_next.to_string()
        } else if new_blocking > 0 || after_errors > 0 {
            "check {\"fix\":\"auto\"}".to_string()
        } else if (normalized_raw_ops.iter())
            .all(|op| matches!(op["op"].as_str(), Some("make_sound" | "place_sounds")))
        {
            // Only sound changed: the picture of the sound shows where it fell.
            "look {\"mode\":\"audio\"}".to_string()
        } else if let Some(moment) = (final_doc.scenes.iter())
            .find_map(|scene| crate::moment::plain_moment(final_doc, scene, &state, &new_codes))
        {
            moment.call()
        } else if let Some(spots) = crate::moment::one_view(&entry.document, final_doc) {
            spots
        } else {
            "look {\"mode\":\"sheet\"}".to_string()
        }
    });
    let mut data = json!({
        "project": project_id,
        "beforeRev": entry.revision,
        "rev": new_rev,
        "merged": updated.merged.unwrap_or(false),
        "conflicts": updated.conflicts.unwrap_or_default(),
        "receiptId": receipt_id,
        "opsApplied": engine_ops_applied.len(),
        "fixed": translated.fixes,
        "notes": block_notes,
        "blocks": block_meta,
        "reports": all_reports,
        "diff": diff,
        "created": receipt_codes,
        "board": board_diff,
    });
    if let Some(cd) = check_delta {
        data["checkDelta"] = cd;
    }
    if let Some(plan) = plan {
        data["plan"] = json!(plan);
    }
    if !finished.is_null() {
        data["finished"] = finished;
    }
    if !deferred_shown.is_empty() {
        data["deferred"] = json!(deferred_shown);
    }

    Ok(ToolResponse::ok(data, summary_parts.join(" | ")).with_next(next_call))
}

fn anim_duration(anim: &kino_schema::Animation) -> f64 {
    crate::layer_span::end_of(anim) - anim.start()
}

fn anim_label(anim: &kino_schema::Animation) -> String {
    if !anim.name().is_empty() {
        anim.name().to_string()
    } else {
        anim.kind_str().to_string()
    }
}

/// Compact created/modified/removed layer and animation codes with resolved times for receipts.
fn summarize_receipt_codes(
    before: &Document,
    after: &Document,
    codes: &kino_store::AgentCodes,
) -> (Vec<String>, String) {
    let before_layers: BTreeMap<&str, &kino_schema::Layer> = before
        .scenes
        .iter()
        .flat_map(|s| s.layers.iter())
        .map(|l| (l.id.as_str(), l))
        .collect();
    let after_layers: BTreeMap<&str, &kino_schema::Layer> = after
        .scenes
        .iter()
        .flat_map(|s| s.layers.iter())
        .map(|l| (l.id.as_str(), l))
        .collect();

    let mut entries = Vec::new();
    for scene in &after.scenes {
        for layer in &scene.layers {
            let lcode = code_of(&layer.id, codes).unwrap_or(&layer.id);
            match before_layers.get(layer.id.as_str()) {
                None => {
                    entries.push(format!(
                        "+{lcode} '{}' {}",
                        layer.name,
                        layer.layer_type.as_str()
                    ));
                }
                Some(prev) if *prev != layer => {
                    entries.push(format!(
                        "~{lcode} '{}' {}",
                        layer.name,
                        layer.layer_type.as_str()
                    ));
                }
                _ => {}
            }
            let prev_anims: BTreeMap<&str, &kino_schema::Animation> = before_layers
                .get(layer.id.as_str())
                .map(|p| p.animations.iter().map(|a| (a.id(), a)).collect())
                .unwrap_or_default();
            for anim in &layer.animations {
                let aid = anim.id();
                let acode = code_of(aid, codes).unwrap_or(aid);
                let start = anim.start();
                let end = start + anim_duration(anim);
                match prev_anims.get(aid) {
                    None => {
                        entries.push(format!(
                            "+{acode} {} {:.2}-{:.2}s",
                            anim_label(anim),
                            start,
                            end
                        ));
                    }
                    Some(prev) if *prev != anim => {
                        entries.push(format!(
                            "~{acode} {} {:.2}-{:.2}s",
                            anim_label(anim),
                            start,
                            end
                        ));
                    }
                    _ => {}
                }
            }
        }
    }
    for id in before_layers.keys() {
        if after_layers.contains_key(id) {
            continue;
        }
        // A layer rebuilt under its name has handed its code on: its "+" line says it.
        if let Some(lcode) = code_of(id, codes) {
            entries.push(format!("-{lcode}"));
        }
    }
    let display = if entries.len() > 12 {
        format!(
            "{} (+{} more)",
            entries[..12].join(", "),
            entries.len() - 12
        )
    } else {
        entries.join(", ")
    };
    (entries, display)
}

/// Inline Layer-1 data-only check delta for all touched scenes. Reuses `cached_data_check`
/// (`0 storeParses`, `0 stateWrites`, `0 fontRegistriesBuilt`).
fn compute_check_delta(
    svc: &AgentService,
    project_id: &str,
    before_rev: u64,
    before_doc: &Document,
    after_rev: u64,
    after_doc: &Document,
    state: &kino_store::AgentState,
) -> Option<Value> {
    let touched_scenes: Vec<&kino_schema::Scene> = after_doc
        .scenes
        .iter()
        .filter(|scene| before_doc.scenes.iter().find(|s| s.id == scene.id) != Some(*scene))
        .collect();
    if touched_scenes.is_empty() {
        return None;
    }

    // Read for the new revision, so the status or check that follows finds this same report kept.
    let mut facts = crate::check_facts::gather(svc, project_id, after_doc, state, None);
    let target_of = |f: &kino_quality::Finding| {
        f.item_id
            .as_deref()
            .or(f.layer_id.as_deref())
            .unwrap_or("")
            .to_string()
    };
    let mut total_errors = 0u64;
    let real_after = crate::critique::real_edit(state, after_doc);
    // Each blocking finding of the new revision: its scene, code, target and message.
    let mut blocking: Vec<(String, String, String, String)> = Vec::new();
    for scene in &touched_scenes {
        if let Ok(rep) =
            svc.cached_data_check(project_id, after_rev, after_doc, scene, None, &facts)
        {
            total_errors += rep.counts.error as u64;
            for f in rep
                .findings
                .iter()
                .filter(|f| kino_quality::blocks_final(f, real_after))
            {
                blocking.push((
                    scene.id.clone(),
                    f.rule.clone(),
                    target_of(f),
                    f.message.clone(),
                ));
            }
        }
    }

    // The old revision is read only to tell which blocking findings are new: with none left there
    // is nothing to compare, and the edit pays for one check, not two.
    let mut before_keys = std::collections::HashSet::new();
    if !blocking.is_empty() {
        facts.remeasure_video(before_doc);
        let real_before = crate::critique::real_edit(state, before_doc);
        for scene in &touched_scenes {
            if blocking.iter().any(|(at, ..)| *at == scene.id)
                && let Some(prev_scene) = before_doc.scenes.iter().find(|s| s.id == scene.id)
                && let Ok(rep) = svc
                    .cached_data_check(project_id, before_rev, before_doc, prev_scene, None, &facts)
            {
                for f in rep
                    .findings
                    .iter()
                    .filter(|f| kino_quality::blocks_final(f, real_before))
                {
                    before_keys.insert((f.rule.clone(), target_of(f)));
                }
            }
        }
    }
    let new_blocking: Vec<Value> = blocking
        .into_iter()
        .filter(|(_, rule, target, _)| !before_keys.contains(&(rule.clone(), target.clone())))
        .map(|(_, rule, target, message)| {
            json!({ "code": rule, "target": target, "message": message })
        })
        .collect();

    let name_of = |id: &str| {
        let all = after_doc.scenes.iter().flat_map(|s| &s.layers);
        let layer = all.into_iter().find(|l| l.id == id);
        layer.map_or_else(|| id.to_string(), |l| l.name.clone())
    };
    let new_count = new_blocking.len();
    let top: Vec<Value> = new_blocking.into_iter().take(3).collect();
    let summary = if new_count > 0 {
        let items: Vec<String> = top
            .iter()
            .map(|f| {
                format!(
                    "{} ({})",
                    f["code"].as_str().unwrap_or("finding"),
                    name_of(f["target"].as_str().unwrap_or(""))
                )
            })
            .collect();
        format!("check: +{new_count} blocking [{}]", items.join(", "))
    } else {
        String::new()
    };
    Some(json!({
        "newFindings": new_count,
        "errors": total_errors,
        "top": top,
        "summary": summary,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn first_full_frame_footage_turns_the_untouched_white_black() {
        let before = kino_schema::create_document();
        let mut after = before.clone();
        let mut clip = kino_schema::create_layer(kino_schema::LayerType::Video);
        (clip.x, clip.y, clip.width, clip.height) = (0.0, 0.0, 640.0, 360.0);
        after.scenes[0].layers.push(clip);
        let built = after.clone();
        assert_eq!(
            super::black_behind_first_footage(&before, &mut after).len(),
            1
        );
        let black = kino_schema::Paint::Solid("#000000".into());
        assert_eq!(after.scenes[0].background, black);
        // A scene that already showed something keeps its white.
        let mut later = built.clone();
        assert!(super::black_behind_first_footage(&built, &mut later).is_empty());
    }

    #[test]
    fn apply_fix_deep_merges_properties_and_removes_nulls() {
        let saved = vec![json!({
            "op": "update_layer",
            "layer": "L1",
            "properties": { "text": "Hello", "fontSise": 48 }
        })];
        let fix = json!({
            "0": { "properties": { "fontSise": null, "fontSize": 48 } }
        });
        let (out, _) = apply_fix(&saved, Some(&fix), Vec::new(), "E1").expect("apply fix");
        assert_eq!(out[0]["properties"]["text"], "Hello");
        assert_eq!(out[0]["properties"]["fontSize"], 48);
        assert!(out[0]["properties"].get("fontSise").is_none());
    }

    #[tokio::test]
    async fn edit_collects_batch_errors_emits_prefilled_retry_and_self_sufficient_receipt() {
        let _perf = crate::tests::perf_gate().read().await;
        let dir = std::env::temp_dir().join(format!("kino-edit-ux-{}", uuid::Uuid::new_v4()));
        let store = std::sync::Arc::new(kino_store::Store::open(&dir).expect("store"));
        let mut doc = kino_schema::create_document();
        doc.id = "p-ux".to_string();
        doc.name = "UX".to_string();
        let mut scene = kino_schema::create_scene_with_id("s1");
        let mut title = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, "l1");
        title.name = "Title".to_string();
        title.text = "Hello".to_string();
        scene.layers.push(title);
        doc.scenes.push(scene);
        store.create_project(doc, None).await.expect("create");

        let svc = AgentService::new(store, crate::ServiceConfig::new(&dir)).expect("svc");
        let caller = CallerContext::for_channel("test");

        // 1. Batch with TWO errors (op 0 typo prop, op 1 typo op name).
        let refused = handle_edit(
            &svc,
            &json!({
                "project": "p-ux",
                "ops": [
                    { "op": "update_layer", "layer": "L1", "properties": { "fontSise": 42 } },
                    { "op": "add_layerr", "layerType": "text", "text": "Sub" }
                ]
            }),
            &caller,
        )
        .await
        .expect("refusal response");
        assert!(!refused.ok);
        let errs = refused.data["errors"].as_array().expect("errors array");
        assert_eq!(errs.len(), 2, "{}", refused.text);
        let next = refused.next.as_deref().expect("retry next");
        assert!(next.starts_with("edit {"), "{next}");
        let retry_json: Value = serde_json::from_str(&next[5..]).expect("valid retry JSON");
        assert_eq!(
            retry_json["fix"]["0"],
            json!({ "properties": { "fontSise": null, "fontSize": 42 } })
        );
        assert_eq!(retry_json["fix"]["1"], json!({ "op": "add_layer" }));

        // 2. Resend the exact pre-filled retry JSON verbatim and verify self-sufficient receipt.
        let mut retry_payload = retry_json;
        retry_payload["project"] = json!("p-ux");
        let ok = handle_edit(&svc, &retry_payload, &caller)
            .await
            .expect("retry ok");
        assert!(ok.ok, "{}", ok.text);
        assert!(ok.text.contains("~L1"), "{}", ok.text);
        assert!(ok.text.contains("+L2"), "{}", ok.text);
        assert!(ok.data["checkDelta"].is_object());
        assert_eq!(
            ok.data["checkDelta"]["newFindings"],
            json!(0),
            "{}",
            ok.data["checkDelta"]
        );
        assert!(
            ok.data["checkDelta"]["errors"].is_u64(),
            "{}",
            ok.data["checkDelta"]
        );
        assert!(
            ok.data["checkDelta"]["summary"].is_string(),
            "{}",
            ok.data["checkDelta"]
        );
        let ok_next = ok.next.as_deref().expect("ok next");
        assert!(!ok_next.contains(" or "), "{ok_next}");
        let (_, args) = ok_next.split_once(' ').expect("verb + json");
        let parsed: Value = serde_json::from_str(args).expect("valid json next");
        assert!(parsed.is_object());

        // 3. A field like no other is dropped by the retry: never an empty retry loop.
        let no_fix = handle_edit(
            &svc,
            &json!({
                "project": "p-ux",
                "ops": [{ "op": "add_layer", "layerType": "text", "text": "Wait", "qqqqqqqq": 2.0 }]
            }),
            &caller,
        )
        .await
        .expect("refused unknown field");
        assert!(!no_fix.ok);
        let no_fix_next = no_fix.next.as_deref().expect("no_fix next");
        assert!(
            no_fix_next.ends_with("\"fix\":{\"0\":{\"qqqqqqqq\":null}}}"),
            "{no_fix_next}"
        );

        // 4. `type` beside the op's name is the layer's type.
        let typed = json!({
            "project": "p-ux",
            "ops": [{ "op": "add_layer", "type": "text", "name": "typed", "text": "Sub" }]
        });
        let typed = handle_edit(&svc, &typed, &caller).await.expect("edits");
        assert!(typed.ok, "{}", typed.text);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn apply_fix_rejects_non_canonical_keys_and_merges_properties_safely() {
        let saved = vec![json!({
            "op": "update_layer",
            "layer": "L1",
            "properties": { "opacity": 0.9, "fill": "#ffffff" }
        })];
        for bad_key in ["+0", "00", "01", "-0", " 0"] {
            assert!(
                apply_fix(
                    &saved,
                    Some(&json!({ bad_key: { "opacity": 0.5 } })),
                    Vec::new(),
                    "E1"
                )
                .is_err(),
                "expected {bad_key} to be rejected"
            );
        }
        // Patch without null values must still merge into existing properties.
        let (merged, _) = apply_fix(
            &saved,
            Some(&json!({ "0": { "properties": { "opacity": 0.5 } } })),
            Vec::new(),
            "E1",
        )
        .expect("merge properties");
        assert_eq!(merged[0]["properties"]["opacity"], json!(0.5));
        assert_eq!(merged[0]["properties"]["fill"], json!("#ffffff"));

        // Patch with null values on an op without `properties` must not insert literal nulls.
        let no_props = vec![json!({ "op": "update_layer", "layer": "L1" })];
        let (cleaned, _) = apply_fix(
            &no_props,
            Some(&json!({ "0": { "properties": { "bad": null, "opacity": 0.7 } } })),
            Vec::new(),
            "E1",
        )
        .expect("strip nulls");
        assert_eq!(cleaned[0]["properties"], json!({ "opacity": 0.7 }));
        assert!(cleaned[0]["properties"].get("bad").is_none());

        let (all_null, _) = apply_fix(
            &no_props,
            Some(&json!({ "0": { "properties": { "bad": null } } })),
            Vec::new(),
            "E1",
        )
        .expect("all null stripped");
        assert!(all_null[0].get("properties").is_none());

        // Pre-existing invalid layer property names are stripped when merging a replacement
        // patch, while valid keys remain and brand-new invalid keys in the patch are kept so
        // validation still rejects them.
        let with_bad_prop = vec![json!({
            "op": "update_layer",
            "layer": "L1",
            "properties": { "startTime": 3, "glowiness": 3, "fill": "#ffffff" }
        })];
        let (repaired, _) = apply_fix(
            &with_bad_prop,
            Some(&json!({ "0": { "properties": { "opacity": 0.5, "bogus": 1 } } })),
            Vec::new(),
            "E1",
        )
        .expect("repair invalid layer property");
        assert!(repaired[0]["properties"].get("glowiness").is_none());
        assert_eq!(
            repaired[0]["properties"]["startTime"],
            json!(3),
            "a time it takes"
        );
        assert_eq!(repaired[0]["properties"]["fill"], json!("#ffffff"));
        assert_eq!(repaired[0]["properties"]["opacity"], json!(0.5));
        assert_eq!(repaired[0]["properties"]["bogus"], json!(1));
    }

    #[tokio::test]
    async fn compute_check_delta_dedups_by_rule_and_target_and_detects_real_edit_transition() {
        let _perf = crate::tests::perf_gate().read().await;
        let dir = std::env::temp_dir().join(format!("kino-delta-test-{}", uuid::Uuid::new_v4()));
        let store = std::sync::Arc::new(kino_store::Store::open(&dir).expect("open store"));
        let mut before_doc = kino_schema::create_document();
        before_doc.id = "p-delta".to_string();
        let mut scene = kino_schema::create_scene_with_id("s1");
        let mut tiny = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, "l1");
        tiny.name = "Tiny".to_string();
        tiny.text = "Hello".to_string();
        tiny.font_size = 18.0;
        tiny.x = 100.0;
        tiny.y = 100.0;
        tiny.width = 400.0;
        tiny.height = 60.0;
        scene.layers.push(tiny);
        before_doc.scenes = vec![scene];
        store
            .create_project(before_doc.clone(), None)
            .await
            .expect("create");
        let svc = AgentService::new(store, crate::ServiceConfig::new(&dir)).expect("svc");
        let state = kino_store::AgentState::default();

        // Tweaking fontSize 18 -> 20 (same rule + target, different message) must NOT report +1 blocking.
        let mut after_tweak = before_doc.clone();
        after_tweak.scenes[0].layers[0].font_size = 20.0;
        let tweak_delta =
            compute_check_delta(&svc, "p-delta", 1, &before_doc, 2, &after_tweak, &state)
                .expect("delta");
        assert_eq!(tweak_delta["newFindings"], json!(0), "{tweak_delta}");

        // Crossing from rough/sketch (9 layers) to real_edit (10 layers, 16s, briefed) flips
        // existing TECHNICAL_WARN_GATES warnings (music_hard_stop) into blocking findings, so
        // compute_check_delta must report +newFindings.
        let mut sketch_doc = before_doc.clone();
        sketch_doc.scenes[0].duration = 16.0;
        let mut music = kino_schema::create_layer_with_id(kino_schema::LayerType::Audio, "music1");
        music.name = "music".to_string();
        music.src = "track.mp3".to_string();
        music.volume = 0.8;
        music.visible = true;
        sketch_doc.scenes[0].layers.push(music);
        for i in 0..7 {
            let mut pad = kino_schema::create_layer_with_id(
                kino_schema::LayerType::Rectangle,
                format!("pad{i}"),
            );
            pad.name = format!("Pad{i}");
            pad.x = (i as f64) * 10.0;
            pad.y = 500.0;
            pad.width = 20.0;
            pad.height = 20.0;
            pad.fill = kino_schema::Paint::Solid("#222222".to_string());
            sketch_doc.scenes[0].layers.push(pad);
        }
        let mut real_doc = sketch_doc.clone();
        let mut tenth =
            kino_schema::create_layer_with_id(kino_schema::LayerType::Rectangle, "pad7");
        tenth.name = "Pad7".to_string();
        tenth.x = 90.0;
        tenth.y = 500.0;
        tenth.width = 20.0;
        tenth.height = 20.0;
        tenth.fill = kino_schema::Paint::Solid("#222222".to_string());
        real_doc.scenes[0].layers.push(tenth);
        let state_with_real = kino_store::AgentState {
            brief: Some(
                json!({ "rev": 1, "fields": { "ask": { "text": "ship ad", "by": "you" } } }),
            ),
            ..kino_store::AgentState::default()
        };
        assert!(!crate::critique::real_edit(&state_with_real, &sketch_doc));
        assert!(crate::critique::real_edit(&state_with_real, &real_doc));
        let transition = compute_check_delta(
            &svc,
            "p-delta",
            3,
            &sketch_doc,
            4,
            &real_doc,
            &state_with_real,
        )
        .expect("transition delta");
        assert!(
            transition["newFindings"].as_u64().is_some_and(|n| n >= 1),
            "expected warnings to promote to blocking when crossing into real_edit: {transition}"
        );
        assert!(
            transition["summary"]
                .as_str()
                .is_some_and(|s| s.contains("blocking")),
            "{transition}"
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn batch_refusal_never_emits_empty_fix_map() {
        let with_op = batch_refusal(
            "E7",
            &[OpRefusal {
                number: 0,
                op_type: "board".to_string(),
                code: "invalid_op",
                message: "bad board".to_string(),
                fix: None,
            }],
        );
        let next = with_op.next.as_deref().expect("next");
        assert!(!next.contains("\"fix\":{\"0\":{}}"), "{next}");
        let (verb, json_part) = next.split_once(' ').expect("verb json");
        assert_eq!(verb, "library");
        let parsed: Value = serde_json::from_str(json_part).expect("valid JSON");
        assert_eq!(parsed["topic"], "op");
        assert_eq!(parsed["name"], "board");

        let without_op = batch_refusal(
            "E8",
            &[OpRefusal {
                number: 0,
                op_type: String::new(),
                code: "invalid_op",
                message: "missing op".to_string(),
                fix: None,
            }],
        );
        assert_eq!(without_op.next.as_deref(), Some("status {}"));

        // One program on many layers has its mistake once, and another mistake stays its own.
        let refused = |number: usize, message: String| OpRefusal {
            number,
            op_type: "add_animation".to_string(),
            code: "op_failed",
            message,
            fix: None,
        };
        let mut many: Vec<OpRefusal> = (0..27)
            .map(|n| {
                refused(
                    n,
                    format!("operation error: The program on Card {n}: line 3: no `glow` here"),
                )
            })
            .collect();
        many.push(refused(
            27,
            "The program on Card 1: line 9: no `heat`".into(),
        ));
        let answer = batch_refusal("E9", &many);
        assert_eq!(answer.text.matches("line 3: no `glow` here").count(), 1);
        assert!(answer.text.contains("Operations 0, 1, 2, ") && answer.text.contains("line 9"));
        let errors = answer.data["errors"].as_array().expect("errors");
        assert_eq!((errors.len(), &errors[0]["opIndexes"][26]), (2, &json!(26)));
    }
}
