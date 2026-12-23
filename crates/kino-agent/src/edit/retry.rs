//! A refused edit sent again by its code: which project it belongs to, and its ops with the fix.

use std::collections::BTreeMap;

use serde_json::Value;

use crate::AgentService;
use crate::call_target::need_project;
use crate::translate::WHEN_WORDS;
use crate::types::{AgentError, CallerContext};

/// A refused edit can be sent again only for the project it was refused on.
pub(super) fn check_retry_entry(
    svc: &AgentService,
    entry: &Value,
    key: &str,
    input: &Value,
    caller: &CallerContext,
) -> Result<(), AgentError> {
    let saved_project = entry.get("projectId").and_then(Value::as_str).unwrap_or("");
    if let Ok(now_project) = need_project(svc, input, caller)
        && !saved_project.is_empty()
        && now_project != saved_project
    {
        return Err(AgentError::NotFound(format!(
            "{key} was refused on project \"{saved_project}\", not \"{now_project}\". Send the operations directly."
        )));
    }
    Ok(())
}

/// The whole edit sent again beside its retry code: `ops` adds a layer the refused edit adds too.
/// Taken as extra ops, every layer would be made twice.
pub(super) fn sent_whole_again(saved: &[Value], extra: &[Value]) -> bool {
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
pub(super) fn apply_fix(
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
