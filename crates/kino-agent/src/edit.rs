//! `edit` verb: atomic document editing via `translate` auto-repair, `blocks_bridge` high-level
//! ops, `kino_ops::apply_operations`, retry cache `E1` for refused edits, `dryRun`, idempotent
//! `receiptId`, revision history snapshots + 3-way merge on concurrent edits, and crew lock checks.

use std::collections::BTreeMap;

use chrono::Utc;
use kino_ops::{OperationContext, apply_operations};
use kino_schema::Document;
use kino_store::{UpdateProjectOptions, create_operation_request, current_turn};
use serde_json::{Value, json};

use crate::AgentService;
use crate::blocks_bridge::{expand_block_op, is_block_op};
use crate::board::settle_board;
use crate::crew::{ClaimResult, LockMode, changed_parts_documents};
use crate::refs::{RefKind, RefResolver, assign_codes, code_of};
use crate::translate::translate_operations;
use crate::types::{AgentError, CallerContext, ToolResponse};

const MAX_REFUSED_CACHED: usize = 64;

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

async fn cache_refused_edit(svc: &AgentService, project_id: &str, payload: Value) -> String {
    let mut cache = svc.refused_edits().write().await;
    if cache.len() >= MAX_REFUSED_CACHED
        && let Some(first_key) = cache.keys().next().cloned()
    {
        cache.remove(&first_key);
    }
    let next_num = cache.len() + 1;
    let mut key = format!("E{next_num}");
    let mut bump = next_num;
    while cache.contains_key(&key) {
        bump += 1;
        key = format!("E{bump}");
    }
    cache.insert(
        key.clone(),
        json!({
            "projectId": project_id,
            "input": payload,
            "cachedAt": Utc::now().to_rfc3339(),
        }),
    );
    key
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

/// Execute the `edit` verb.
pub async fn handle_edit(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    // Support `retry: "E1"` (or `retryId: "E1"`) by loading the cached refused payload.
    let effective_input: Value = if let Some(retry_id) = input
        .get("retry")
        .or_else(|| input.get("retryId"))
        .and_then(Value::as_str)
    {
        let key = retry_id.trim().to_ascii_uppercase();
        let cached = svc.refused_edits().read().await.get(&key).cloned();
        let Some(entry) = cached else {
            return Err(AgentError::NotFound(format!(
                "No cached refused edit \"{retry_id}\". Send the operations directly."
            )));
        };
        let mut merged = entry.get("input").cloned().unwrap_or_else(|| json!({}));
        if let (Some(base), Some(patch)) = (merged.as_object_mut(), input.as_object()) {
            for (k, v) in patch {
                if k != "retry" && k != "retryId" {
                    base.insert(k.clone(), v.clone());
                }
            }
        }
        merged
    } else {
        input.clone()
    };

    let project_id = resolve_project_id(svc, &effective_input, caller)?;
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
        .or_else(|| entry.document.scenes.first().map(|s| s.id.clone()))
        .unwrap_or_default();

    // 1. Translate ergonomic agent ops + auto-repair common mistakes.
    let translated =
        match translate_operations(&entry.document, &mut resolver, &default_scene_id, &raw_ops) {
            Ok(t) => t,
            Err(err) => {
                let retry_code = cache_refused_edit(svc, &project_id, effective_input).await;
                let mut resp =
                    ToolResponse::error("bad_op", format!("{err} (retryId: {retry_code})"))
                        .with_exit_code(2);
                if let Some(obj) = resp.data.as_object_mut() {
                    obj.insert("opIndex".to_string(), json!(err.index));
                    obj.insert("opType".to_string(), json!(err.op_type));
                    obj.insert("fix".to_string(), json!(err.fix_hint));
                    obj.insert("suggestions".to_string(), json!(err.suggestions));
                    obj.insert("example".to_string(), json!(err.example));
                    obj.insert("retryId".to_string(), json!(retry_code));
                }
                return Ok(resp);
            }
        };

    // 2. Apply operations sequentially, expanding any high-level block ops against the live doc.
    let mut working_doc = entry.document.clone();
    let mut engine_ops_applied: Vec<Value> = Vec::new();
    let mut block_notes: Vec<String> = Vec::new();
    let mut block_meta: Vec<Value> = Vec::new();
    let mut all_reports: Vec<Value> = Vec::new();
    let op_ctx = OperationContext::default();

    for (idx, op) in translated.operations.iter().enumerate() {
        let op_type = op.get("type").and_then(Value::as_str).unwrap_or("");
        if is_block_op(op_type) {
            let scene_id = op
                .get("sceneId")
                .and_then(Value::as_str)
                .unwrap_or(&default_scene_id);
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
                                let retry_code =
                                    cache_refused_edit(svc, &project_id, effective_input).await;
                                let mut resp = ToolResponse::error(
                                    "op_failed",
                                    format!(
                                        "op {} ({op_type}): {e} (retryId: {retry_code})",
                                        idx + 1
                                    ),
                                )
                                .with_exit_code(2);
                                if let Some(obj) = resp.data.as_object_mut() {
                                    obj.insert("retryId".to_string(), json!(retry_code));
                                }
                                return Ok(resp);
                            }
                        }
                    }
                }
                Err(msg) => {
                    let retry_code = cache_refused_edit(svc, &project_id, effective_input).await;
                    let mut resp = ToolResponse::error(
                        "block_failed",
                        format!("op {} ({op_type}): {msg} (retryId: {retry_code})", idx + 1),
                    )
                    .with_exit_code(2);
                    if let Some(obj) = resp.data.as_object_mut() {
                        obj.insert("retryId".to_string(), json!(retry_code));
                    }
                    return Ok(resp);
                }
            }
        } else {
            match apply_operations(&working_doc, std::slice::from_ref(op), &op_ctx) {
                Ok(applied) => {
                    working_doc = applied.document;
                    engine_ops_applied.push(op.clone());
                    for r in applied.reports {
                        if let Ok(v) = serde_json::to_value(r) {
                            all_reports.push(v);
                        }
                    }
                }
                Err(e) => {
                    let retry_code = cache_refused_edit(svc, &project_id, effective_input).await;
                    let mut resp = ToolResponse::error(
                        "op_failed",
                        format!("op {} ({op_type}): {e} (retryId: {retry_code})", idx + 1),
                    )
                    .with_exit_code(2);
                    if let Some(obj) = resp.data.as_object_mut() {
                        obj.insert("opIndex".to_string(), json!(idx));
                        obj.insert("opType".to_string(), json!(op_type));
                        obj.insert("retryId".to_string(), json!(retry_code));
                    }
                    return Ok(resp);
                }
            }
        }
    }

    // 3. Dry-run returns preview diff without writing store.json or agent_state.
    if dry_run {
        let preview_codes = assign_codes(&base_codes, &working_doc, &translated.reserved_codes);
        let diff = summarize_diff(&entry.document, &working_doc, &preview_codes);
        let text = format!(
            "dry-run ok: {} op(s) validated on {} (rev {}). No changes saved.",
            translated.operations.len(),
            project_id,
            entry.revision
        );
        return Ok(ToolResponse::ok(
            json!({
                "project": project_id,
                "rev": entry.revision,
                "dryRun": true,
                "opsCount": engine_ops_applied.len(),
                "fixed": translated.fixes,
                "notes": block_notes,
                "diff": diff,
            }),
            text,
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
    let new_codes = assign_codes(&base_codes, final_doc, &translated.reserved_codes);
    let diff = summarize_diff(&entry.document, final_doc, &new_codes);

    // 6. Persist updated codes, turn edit entry, and settle approved storyboard in ONE state write.
    let now_ms = Utc::now().timestamp_millis();
    let board_diff = svc
        .agent_state()
        .update(&project_id, |draft| {
            draft.codes = new_codes.clone();
            let turn = current_turn(draft, now_ms);
            turn.edits.push(json!({
                "before": entry.revision,
                "after": new_rev,
                "ops": engine_ops_applied.len(),
                "at": Utc::now().to_rfc3339(),
            }));
            settle_board(draft, final_doc)
        })
        .await?;

    let mut summary_parts = vec![format!(
        "rev {} -> {} ({} op(s))",
        entry.revision,
        new_rev,
        engine_ops_applied.len().max(translated.operations.len())
    )];
    if updated.merged == Some(true) {
        let c = updated.conflicts.as_ref().map(|v| v.len()).unwrap_or(0);
        summary_parts.push(format!("merged ({c} conflict(s))"));
    }
    if !translated.fixes.is_empty() {
        summary_parts.push(format!("fixed: {}", translated.fixes.join("; ")));
    }
    if !block_notes.is_empty() {
        summary_parts.push(block_notes.join("; "));
    }
    if let Some(bd) = &board_diff
        && !bd.lapse.is_empty()
    {
        summary_parts.push(format!("board approval lapsed: {}", bd.lapse.join("; ")));
    }

    let data = json!({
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
        "board": board_diff,
    });

    Ok(ToolResponse::ok(data, summary_parts.join(" | "))
        .with_next("check {} or look {mode:\"sheet\"}"))
}
