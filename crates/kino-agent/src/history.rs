//! `history` verb: `list`, `undo`/`revert`, `redo`, `restore`, and `diff` backed by
//! `kino_store`'s 50-revision immutable snapshot archive and 3-way document merge.
//!
//! `history { action: "list" }` and `diff` are strictly read-only on `store.json`.

use std::collections::BTreeMap;

use chrono::Utc;
use kino_ops::merge::{MergeOptions, merge_documents_with_options};
use kino_schema::Document;
use kino_store::{AgentState, AgentTurn, ProjectEntry, UpdateProjectOptions};
use serde_json::{Value, json};

use crate::AgentService;
use crate::board::settle_board;
use crate::call_target::need_project;
use crate::refs::{assign_codes, closest, code_of};
use crate::types::{AgentError, CallerContext, ToolResponse};

fn diff_documents(before: &Document, after: &Document, codes: &kino_store::AgentCodes) -> Value {
    let before_scenes: BTreeMap<&str, &kino_schema::Scene> =
        before.scenes.iter().map(|s| (s.id.as_str(), s)).collect();
    let after_scenes: BTreeMap<&str, &kino_schema::Scene> =
        after.scenes.iter().map(|s| (s.id.as_str(), s)).collect();

    let mut scenes_added = Vec::new();
    let mut scenes_removed = Vec::new();
    let mut scenes_changed = Vec::new();
    for (id, scene) in &after_scenes {
        match before_scenes.get(id) {
            None => scenes_added.push(code_of(id, codes).unwrap_or(id).to_string()),
            Some(prev)
                if prev.name != scene.name
                    || prev.duration != scene.duration
                    || prev.width != scene.width
                    || prev.height != scene.height
                    || prev.background != scene.background =>
            {
                scenes_changed.push(code_of(id, codes).unwrap_or(id).to_string());
            }
            _ => {}
        }
    }
    for id in before_scenes.keys() {
        if !after_scenes.contains_key(id) {
            scenes_removed.push(code_of(id, codes).unwrap_or(id).to_string());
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

    let mut layers_added = Vec::new();
    let mut layers_removed = Vec::new();
    let mut layers_changed = Vec::new();
    for (id, layer) in &after_layers {
        match before_layers.get(id) {
            None => layers_added.push(code_of(id, codes).unwrap_or(id).to_string()),
            Some(prev) if *prev != *layer => {
                layers_changed.push(code_of(id, codes).unwrap_or(id).to_string());
            }
            _ => {}
        }
    }
    for id in before_layers.keys() {
        if !after_layers.contains_key(id) {
            layers_removed.push(code_of(id, codes).unwrap_or(id).to_string());
        }
    }

    json!({
        "nameChanged": before.name != after.name,
        "scenesAdded": scenes_added,
        "scenesRemoved": scenes_removed,
        "scenesChanged": scenes_changed,
        "layersAdded": layers_added,
        "layersRemoved": layers_removed,
        "layersChanged": layers_changed,
    })
}

/// The versions before and after a turn's change as it stands now. A redone turn made its change
/// at the redo, not at its first edits.
fn applied_span(turn: &AgentTurn) -> Option<(u64, u64)> {
    if let Some(rev) = turn.extra.get("redoneRev").and_then(Value::as_u64) {
        return Some((rev.saturating_sub(1), rev));
    }
    let before = turn.edits.first()?.get("before")?.as_u64()?;
    let after = turn.edits.last()?.get("after")?.as_u64()?;
    Some((before, after))
}

/// One undo that can be redone: the version it made, and its turn (None: it stepped back over a
/// save that has no turn).
struct Undone {
    rev: u64,
    turn: Option<String>,
}

fn undone_turn(turn: &AgentTurn) -> Option<Undone> {
    if turn.reverted != Some(true) {
        return None;
    }
    Some(Undone {
        rev: turn.extra.get("revertedRev")?.as_u64()?,
        turn: Some(turn.id.clone()),
    })
}

/// The undo that was made last and is not redone yet.
fn last_undone(state: &AgentState) -> Option<Undone> {
    let plain = state.extra.get("lastUndoRev").and_then(Value::as_u64);
    let plain = plain.map(|before| Undone {
        rev: before + 1,
        turn: None,
    });
    let turns = state.turns.iter().filter_map(undone_turn);
    turns.chain(plain).max_by_key(|undone| undone.rev)
}

/// The project with the change from version `from` to version `to` made on it, and the number of
/// values that were also changed later (the asked change wins those). All other later edits stay.
/// Undo and redo both go through here, so neither can put an old version over newer work.
async fn replay_change(
    svc: &AgentService,
    entry: &ProjectEntry,
    from: u64,
    to: u64,
    gone: impl Fn(u64) -> String,
) -> Result<(Document, usize), AgentError> {
    let kept = async |rev: u64| {
        svc.store()
            .get_project_revision(&entry.document.id, rev)
            .await?
            .ok_or_else(|| AgentError::NotFound(gone(rev)))
    };
    let target = kept(to).await?;
    if entry.revision == from {
        return Ok((target, 0));
    }
    let base = kept(from).await?;
    let options = MergeOptions {
        preserve_changed_ours: true,
    };
    let merged = merge_documents_with_options(&base, &target, &entry.document, options)
        .map_err(|e| AgentError::Internal(format!("Undo merge failed: {e}")))?;
    Ok((merged.document, merged.conflicts.len()))
}

/// Execute the `history` verb (`list`, `undo`/`revert`, `redo`, `restore`, `diff`).
pub async fn handle_history(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let project_id = need_project(svc, input, caller)?;
    let action = input
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("list")
        .trim()
        .to_ascii_lowercase();

    match action.as_str() {
        "list" => handle_list(svc, &project_id).await,
        "undo" | "revert" => handle_undo(svc, &project_id, input).await,
        "redo" => handle_redo(svc, &project_id, input).await,
        "restore" => handle_restore(svc, &project_id, input).await,
        "diff" => handle_diff(svc, &project_id, input).await,
        other => {
            let valid = ["list", "undo", "revert", "redo", "restore", "diff"]
                .iter()
                .map(|s| (*s).to_string())
                .collect::<Vec<_>>();
            let near = closest(other, &valid, 2);
            let hint = if near.is_empty() {
                String::new()
            } else {
                format!(" Did you mean {}?", near.join(", "))
            };
            Err(AgentError::InvalidInput(format!(
                "Unknown history action \"{other}\".{hint}"
            )))
        }
    }
}

async fn handle_list(svc: &AgentService, project_id: &str) -> Result<ToolResponse, AgentError> {
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let state = svc.agent_state().read(project_id).await?;

    let turns = &state.turns;
    let recent_start = turns.len().saturating_sub(15);
    let recent = &turns[recent_start..];

    let mut lines = vec![format!(
        "rev {} | {} turn(s){}",
        entry.revision,
        turns.len(),
        if turns.len() > 15 { " (last 15)" } else { "" }
    )];

    let mut turn_rows = Vec::new();
    for t in recent {
        let first_before = t
            .edits
            .first()
            .and_then(|e| e.get("before"))
            .and_then(Value::as_u64);
        let last_after = t
            .edits
            .last()
            .and_then(|e| e.get("after"))
            .and_then(Value::as_u64);
        let revertible = match applied_span(t).map(|(before, _)| before) {
            Some(rev) => svc
                .store()
                .get_project_revision(project_id, rev)
                .await?
                .is_some(),
            None => false,
        };
        let rev_span = match (first_before, last_after) {
            (Some(b), Some(a)) => format!(
                " | {} edit(s) rev {b}->{a}{}",
                t.edits.len(),
                if revertible { "" } else { " (too old)" }
            ),
            _ => " | no edits".to_string(),
        };
        let reverted_tag = if t.reverted == Some(true) {
            " [reverted]"
        } else {
            ""
        };
        let time_short = t.started_at.get(11..16).unwrap_or(&t.started_at);
        lines.push(format!(
            "  {} {} {} call(s){rev_span}{reverted_tag}",
            t.id, time_short, t.calls
        ));
        turn_rows.push(json!({
            "id": t.id,
            "startedAt": t.started_at,
            "calls": t.calls,
            "edits": t.edits.len(),
            "beforeRev": first_before,
            "afterRev": last_after,
            "revertible": revertible,
            "reverted": t.reverted.unwrap_or(false),
        }));
    }

    let in_video = |name: &String| entry.document.scenes.iter().any(|s| &s.name == name);
    let gone: Vec<_> = entry
        .deleted_scenes
        .iter()
        .rev()
        .filter(|kept| !kept.scenes.iter().all(in_video))
        .take(5)
        .collect();
    if !gone.is_empty() {
        lines.push("Deleted scenes, newest first ({action:\"restore\", scene} brings one back and keeps later work):".to_string());
    }
    for kept in gone {
        let names: Vec<String> = kept.scenes.iter().map(|name| format!("'{name}'")).collect();
        lines.push(format!(
            "  {} last in rev {}",
            names.join(", "),
            kept.revision
        ));
    }

    lines.push(
        "Use history {action:\"undo\"} to undo the last turn, {action:\"undo\", rev} for only the edit that made rev, or {action:\"restore\", rev} for a snapshot."
            .to_string(),
    );

    Ok(ToolResponse::ok(
        json!({
            "project": project_id,
            "rev": entry.revision,
            "turns": turn_rows,
            "totalTurns": turns.len(),
            "deletedScenes": entry.deleted_scenes,
            "stepLog": state.step_log,
        }),
        lines.join("\n"),
    ))
}

async fn handle_undo(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let entry = svc
        .store()
        .get_project(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let state = svc.agent_state().read(project_id).await?;

    let turn_req = input.get("turn").and_then(Value::as_str);
    let rev_req = input
        .get("rev")
        .or_else(|| input.get("revision"))
        .and_then(Value::as_u64);
    if turn_req.is_some() && rev_req.is_some() {
        return Err(AgentError::InvalidInput(
            "Undo takes turn (all of its edits) or rev (only the edit that made it), not both."
                .to_string(),
        ));
    }
    if let Some(rev) = rev_req
        && !(2..=entry.revision).contains(&rev)
    {
        return Err(AgentError::InvalidInput(format!(
            "No edit made rev {rev}: rev is 2 to {} here.",
            entry.revision
        )));
    }
    let target_turn = match turn_req {
        _ if rev_req.is_some() => None,
        Some(tid) => state
            .turns
            .iter()
            .find(|t| t.id.eq_ignore_ascii_case(tid.trim()))
            .cloned(),
        None => state
            .turns
            .iter()
            .filter(|t| !t.edits.is_empty() && t.reverted != Some(true))
            .max_by_key(|t| applied_span(t).map(|(_, after)| after))
            .cloned(),
    };

    // Fallback when no turn metadata exists yet: step back one revision in store history.
    let (before_rev, after_rev, turn_id_opt) = if let Some(rev) = rev_req {
        (rev - 1, rev, None)
    } else if let Some(turn) = target_turn {
        if turn.edits.is_empty() {
            return Err(AgentError::InvalidInput(format!(
                "Turn {} made no edits.",
                turn.id
            )));
        }
        if turn.reverted == Some(true) {
            return Err(AgentError::InvalidInput(format!(
                "Turn {} was already reverted.",
                turn.id
            )));
        }
        let (b, a) = applied_span(&turn)
            .ok_or_else(|| AgentError::Internal("Turn edit missing its revisions.".to_string()))?;
        (b, a, Some(turn.id))
    } else if turn_req.is_some() {
        return Err(AgentError::NotFound(format!(
            "Turn \"{}\" not found.",
            turn_req.unwrap_or("")
        )));
    } else if last_undone(&state).is_some_and(|undone| undone.rev == entry.revision) {
        // One step back from an undo would bring the undone edit back.
        return Err(AgentError::InvalidInput(
            "Nothing left to undo: the last change is already undone.".to_string(),
        ));
    } else if entry.revision > 1 {
        (entry.revision - 1, entry.revision, None)
    } else {
        return Err(AgentError::InvalidInput(
            "Nothing to undo (already at rev 1).".to_string(),
        ));
    };

    let (next_doc, conflict_count) = replay_change(svc, &entry, after_rev, before_rev, |rev| {
        if rev == before_rev {
            format!("Revision {rev} is older than the 50 kept snapshots and cannot be undone.")
        } else {
            format!("Revision {rev} is no longer kept for 3-way undo merge.")
        }
    })
    .await?;

    let updated = svc
        .store()
        .update_project(
            project_id,
            next_doc,
            entry.revision,
            UpdateProjectOptions::with_ops_merge(),
        )
        .await?;

    let new_rev = updated.entry.revision;
    let codes = assign_codes(&state.codes, &updated.entry.document, &Default::default());
    let diff = diff_documents(&entry.document, &updated.entry.document, &codes);

    let board = svc
        .agent_state()
        .update(project_id, |draft| {
            draft.codes = codes.clone();
            draft.turn_break = Some(true);
            if let Some(tid) = &turn_id_opt
                && let Some(t) = draft.turns.iter_mut().find(|t| &t.id == tid)
            {
                t.reverted = Some(true);
                t.extra
                    .insert("revertedAt".to_string(), json!(Utc::now().to_rfc3339()));
                t.extra.insert("revertedRev".to_string(), json!(new_rev));
                t.extra.remove("redoneRev");
            } else {
                draft
                    .extra
                    .insert("lastUndoRev".to_string(), json!(new_rev - 1));
            }
            settle_board(
                draft,
                &entry.document,
                &updated.entry.document,
                updated.entry.revision,
            )
        })
        .await?;

    let label = turn_id_opt
        .as_deref()
        .map(|id| format!("undid turn {id}"))
        .unwrap_or_else(|| format!("undid rev {after_rev}"));
    let text = format!(
        "{label} (restored rev {before_rev} -> now rev {new_rev}, {conflict_count} conflict(s))"
    );

    Ok(ToolResponse::ok(
        json!({
            "project": project_id,
            "action": "undo",
            "turn": turn_id_opt,
            "fromRev": entry.revision,
            "restoredRev": before_rev,
            "rev": new_rev,
            "conflicts": conflict_count,
            "diff": diff,
            "board": board,
        }),
        text,
    ))
}

async fn handle_redo(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let entry = svc
        .store()
        .get_project(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let state = svc.agent_state().read(project_id).await?;

    let turn_req = input.get("turn").and_then(Value::as_str);
    let undone = match turn_req {
        Some(tid) => {
            let turn = state
                .turns
                .iter()
                .find(|t| t.id.eq_ignore_ascii_case(tid.trim()))
                .ok_or_else(|| AgentError::NotFound(format!("Turn \"{tid}\" not found.")))?;
            undone_turn(turn).ok_or_else(|| {
                AgentError::InvalidInput(format!("Turn {} is not undone.", turn.id))
            })?
        }
        None => last_undone(&state).ok_or_else(|| {
            AgentError::InvalidInput("Nothing to redo (no reverted turn found).".to_string())
        })?,
    };

    // A redo takes back what the undo changed: from the version the undo made to the one before.
    let target_rev = undone.rev.saturating_sub(1);
    let turn_id_opt = undone.turn;
    let (next_doc, conflict_count) = replay_change(svc, &entry, undone.rev, target_rev, |rev| {
        format!(
            "Revision {rev} is no longer in the 50-revision history, so this edit cannot be redone."
        )
    })
    .await?;

    let updated = svc
        .store()
        .update_project(
            project_id,
            next_doc,
            entry.revision,
            UpdateProjectOptions::with_ops_merge(),
        )
        .await?;
    let new_rev = updated.entry.revision;
    let codes = assign_codes(&state.codes, &updated.entry.document, &Default::default());
    let diff = diff_documents(&entry.document, &updated.entry.document, &codes);

    let board = svc
        .agent_state()
        .update(project_id, |draft| {
            draft.codes = codes.clone();
            draft.turn_break = Some(true);
            if let Some(tid) = &turn_id_opt
                && let Some(t) = draft.turns.iter_mut().find(|t| &t.id == tid)
            {
                t.reverted = Some(false);
                t.extra.insert("redoneRev".to_string(), json!(new_rev));
            } else {
                draft.extra.remove("lastUndoRev");
            }
            settle_board(
                draft,
                &entry.document,
                &updated.entry.document,
                updated.entry.revision,
            )
        })
        .await?;

    let text = format!("redid rev {target_rev} -> now rev {new_rev}, {conflict_count} conflict(s)");
    Ok(ToolResponse::ok(
        json!({
            "project": project_id,
            "action": "redo",
            "turn": turn_id_opt,
            "redoneRev": target_rev,
            "rev": new_rev,
            "conflicts": conflict_count,
            "diff": diff,
            "board": board,
        }),
        text,
    ))
}

/// The video as it is now, plus one scene from an older version, at its old place.
fn with_scene_back(
    now: &Document,
    old: &Document,
    name: &str,
    old_rev: u64,
) -> Result<Document, AgentError> {
    let (index, scene) = old
        .scenes
        .iter()
        .enumerate()
        .find(|(_, s)| {
            (s.id == name || s.name.eq_ignore_ascii_case(name))
                && !now.scenes.iter().any(|kept| kept.id == s.id)
        })
        .ok_or_else(|| {
            AgentError::InvalidInput(format!(
                "Rev {old_rev} has no scene \"{name}\" that is missing from the video now."
            ))
        })?;
    let mut next = now.clone();
    next.scenes
        .insert(index.min(next.scenes.len()), scene.clone());
    Ok(next)
}

async fn handle_restore(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let scene = input
        .get("scene")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|name| !name.is_empty());
    let kept_rev = match scene {
        Some(name) => svc
            .store()
            .get_project_readonly(project_id)
            .await?
            .and_then(|entry| {
                let mut kept = entry.deleted_scenes.iter().rev();
                kept.find(|kept| kept.scenes.iter().any(|s| s.eq_ignore_ascii_case(name)))
                    .map(|kept| kept.revision)
            }),
        None => None,
    };
    let target_rev = input
        .get("rev")
        .or_else(|| input.get("revision"))
        .and_then(Value::as_u64)
        .or(kept_rev)
        .ok_or_else(|| {
            AgentError::InvalidInput(match scene {
                Some(name) => format!(
                    "No deleted scene named \"{name}\" is kept. history lists the deleted scenes."
                ),
                None => "history restore requires \"rev\" (positive integer).".to_string(),
            })
        })?;

    let entry = svc
        .store()
        .get_project(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let snapshot = svc
        .store()
        .get_project_revision(project_id, target_rev)
        .await?
        .ok_or_else(|| {
            AgentError::NotFound(format!(
                "Revision {target_rev} is no longer kept (the last 50 revisions are archived)."
            ))
        })?;
    let snapshot = match scene {
        Some(name) => with_scene_back(&entry.document, &snapshot, name, target_rev)?,
        None => snapshot,
    };

    let updated = svc
        .store()
        .update_project(
            project_id,
            snapshot,
            entry.revision,
            UpdateProjectOptions::with_ops_merge(),
        )
        .await?;
    let new_rev = updated.entry.revision;
    let state = svc.agent_state().read(project_id).await?;
    let codes = assign_codes(&state.codes, &updated.entry.document, &Default::default());
    let diff = diff_documents(&entry.document, &updated.entry.document, &codes);

    let board = svc
        .agent_state()
        .update(project_id, |draft| {
            draft.codes = codes.clone();
            draft.turn_break = Some(true);
            settle_board(
                draft,
                &entry.document,
                &updated.entry.document,
                updated.entry.revision,
            )
        })
        .await?;

    let text = match scene {
        Some(name) => format!(
            "brought back scene '{name}' from rev {target_rev}; later work kept -> now rev {new_rev}"
        ),
        None => format!("restored rev {target_rev} -> now rev {new_rev}"),
    };
    Ok(ToolResponse::ok(
        json!({
            "project": project_id,
            "action": "restore",
            "restoredRev": target_rev,
            "rev": new_rev,
            "diff": diff,
            "board": board,
        }),
        text,
    ))
}

async fn handle_diff(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;

    let to_rev = input
        .get("to")
        .or_else(|| input.get("rev"))
        .and_then(Value::as_u64)
        .unwrap_or(entry.revision);
    let from_rev = input
        .get("from")
        .and_then(Value::as_u64)
        .unwrap_or_else(|| to_rev.saturating_sub(1).max(1));

    let from_doc = if from_rev == entry.revision {
        (*entry.document).clone()
    } else {
        svc.store()
            .get_project_revision(project_id, from_rev)
            .await?
            .ok_or_else(|| {
                AgentError::NotFound(format!("Revision {from_rev} is not in history."))
            })?
    };
    let to_doc = if to_rev == entry.revision {
        (*entry.document).clone()
    } else {
        svc.store()
            .get_project_revision(project_id, to_rev)
            .await?
            .ok_or_else(|| AgentError::NotFound(format!("Revision {to_rev} is not in history.")))?
    };

    let state = svc.agent_state().read(project_id).await?;
    let codes = assign_codes(&state.codes, &to_doc, &Default::default());
    let diff = diff_documents(&from_doc, &to_doc, &codes);

    let text = format!(
        "diff {} rev {} -> {}: +{} / ~{} / -{} layers",
        project_id,
        from_rev,
        to_rev,
        diff.get("layersAdded")
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0),
        diff.get("layersChanged")
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0),
        diff.get("layersRemoved")
            .and_then(Value::as_array)
            .map(|a| a.len())
            .unwrap_or(0),
    );

    Ok(ToolResponse::ok(
        json!({
            "project": project_id,
            "fromRev": from_rev,
            "toRev": to_rev,
            "diff": diff,
        }),
        text,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::timeline_edit::{TimelineEditOp, commit_timeline_edit};
    use crate::types::ToolVerb;
    use kino_schema::{LayerType, create_document, create_layer_with_id};

    async fn history(svc: &AgentService, input: Value) -> Result<ToolResponse, AgentError> {
        svc.call(ToolVerb::History, input, CallerContext::for_channel("test"))
            .await
    }

    async fn delete(svc: &AgentService, project: &str, layer: &str) {
        let op = TimelineEditOp::DeleteLayers {
            scene_index: 0,
            layer_ids: vec![layer.to_string()],
        };
        commit_timeline_edit(svc, project, &op).await.expect(layer);
    }

    async fn layers(svc: &AgentService, project: &str) -> String {
        let entry = svc.store().get_project_readonly(project).await;
        let doc = entry.unwrap().unwrap().document;
        let ids: Vec<&str> = doc.scenes[0].layers.iter().map(|l| l.id.as_str()).collect();
        ids.join(" ")
    }

    #[tokio::test]
    async fn undo_with_a_rev_takes_back_only_the_edit_that_made_it() {
        let dir = std::env::temp_dir().join(format!("kino-undo-rev-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("folder");
        let svc = AgentService::open(crate::ServiceConfig::new(&dir)).expect("service");
        let mut doc = create_document();
        doc.scenes[0].layers = ["a", "b", "c", "d"]
            .map(|id| create_layer_with_id(LayerType::Rectangle, id))
            .to_vec();
        let made = svc.store().create_project(doc, None).await.unwrap();
        let id = made.document.id.clone();
        for layer in ["a", "b", "c"] {
            delete(&svc, &id, layer).await;
        }
        // The edit that took b out made rev 3; the ones before and after it stay.
        let undo = |rev: u64| json!({ "action": "undo", "project": id, "rev": rev });
        let undone = history(&svc, undo(3)).await.expect("undo rev 3");
        assert!(undone.text.contains("undid rev 3"), "{}", undone.text);
        assert_eq!(layers(&svc, &id).await, "b d");
        let redo = json!({ "action": "redo", "project": id });
        history(&svc, redo).await.expect("redo");
        assert_eq!(layers(&svc, &id).await, "d");
        for rev in [0, 1, 99] {
            assert!(history(&svc, undo(rev)).await.is_err(), "rev {rev}");
        }
        assert_eq!(layers(&svc, &id).await, "d");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn redo_brings_back_the_last_undone_edit_and_keeps_later_ones() {
        let dir = std::env::temp_dir().join(format!("kino-redo-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("folder");
        let svc = AgentService::open(crate::ServiceConfig::new(&dir)).expect("service");
        let mut doc = create_document();
        doc.scenes[0].layers = ["a", "b", "c", "d"]
            .map(|id| create_layer_with_id(LayerType::Rectangle, id))
            .to_vec();
        let id = svc
            .store()
            .create_project(doc, None)
            .await
            .unwrap()
            .document
            .id;
        let undo = json!({ "action": "undo", "project": id });
        let redo = json!({ "action": "redo", "project": id });

        delete(&svc, &id, "a").await;
        delete(&svc, &id, "b").await;
        history(&svc, undo.clone()).await.expect("undo b");
        history(&svc, undo.clone()).await.expect("undo a");
        assert_eq!(layers(&svc, &id).await, "a b c d");
        // Nothing is left to undo: one undo more must not bring an edit back.
        assert!(history(&svc, undo.clone()).await.is_err());

        // An edit made after the undo stays, and the edits come back in their first order.
        delete(&svc, &id, "c").await;
        history(&svc, redo.clone()).await.expect("redo a");
        assert_eq!(layers(&svc, &id).await, "b d");
        // Undo takes back the redone edit, not the older one that is last in the list.
        history(&svc, undo.clone()).await.expect("undo a again");
        assert_eq!(layers(&svc, &id).await, "a b d");
        history(&svc, redo.clone()).await.expect("redo a again");
        history(&svc, redo.clone()).await.expect("redo b");
        assert_eq!(layers(&svc, &id).await, "d");
        assert!(history(&svc, redo.clone()).await.is_err());

        // A version that is no longer kept is refused, and nothing changes.
        history(&svc, undo).await.expect("undo b");
        svc.agent_state()
            .update(&id, |draft| {
                for turn in draft.turns.iter_mut().filter(|t| t.reverted == Some(true)) {
                    turn.extra.insert("revertedRev".to_string(), json!(900));
                }
            })
            .await
            .expect("state");
        let refused = history(&svc, redo).await.unwrap_err().to_string();
        assert!(refused.contains("no longer"), "{refused}");
        assert_eq!(layers(&svc, &id).await, "b d");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
