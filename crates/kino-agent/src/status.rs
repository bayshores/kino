//! `status` verb: compact project summary, active scene outline with short codes, counts,
//! open notes/stops/approvals/renders, quick data-only check summary, and `next:` suggestion.
//!
//! Strictly read-only on `store.json` (`storeWrites == 0`) and performs zero direct
//! `agent_state` writes (coalesced into the single turn update in `service.rs`).

use kino_schema::{Document, Scene};
use serde_json::{Value, json};

use crate::AgentService;
use crate::board::board_pace_summary;
use crate::brief::brief_checklist;
use crate::refs::{RefKind, RefResolver, assign_codes, code_of, ref_name};
use crate::stops::{stops_summary, waiting_stop};
use crate::types::{AgentError, CallerContext, ToolResponse};

const LAYERS_PER_PAGE: usize = 30;

fn resolve_target_project(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Option<String> {
    input
        .get("project")
        .or_else(|| input.get("projectId"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| caller.project_id.clone())
        .or_else(|| svc.current_project().read())
}

fn select_scene<'a>(
    doc: &'a Document,
    codes: &kino_store::AgentCodes,
    requested: Option<&str>,
    saved_focus: Option<&str>,
) -> Result<&'a Scene, AgentError> {
    if let Some(req) = requested.filter(|s| !s.trim().is_empty()) {
        let resolver = RefResolver::new(doc, codes);
        let id = resolver
            .resolve(req, RefKind::Scene)
            .map_err(|e| AgentError::NotFound(e.message))?;
        return doc
            .scenes
            .iter()
            .find(|s| s.id == id)
            .ok_or_else(|| AgentError::NotFound(format!("Scene \"{req}\" not found.")));
    }
    if let Some(focus_id) = saved_focus
        && let Some(scene) = doc.scenes.iter().find(|s| s.id == focus_id)
    {
        return Ok(scene);
    }
    doc.scenes
        .first()
        .ok_or_else(|| AgentError::NotFound("Project has no scenes.".to_string()))
}

fn plural(count: usize, singular: &str) -> String {
    if count == 1 {
        format!("{count} {singular}")
    } else {
        format!("{count} {singular}s")
    }
}

/// What status says comes next (the original's statusMove): its direction line, its step and the
/// exact call for the step (none when the step is building). Before any stop round they are the
/// brief's (`brief_save::next_move`), whose step names the board stop once the brief is settled;
/// after, they follow the latest round. A critique round counts only while it waits. Not ported:
/// the other stops of the plan (rough, color, sound), an earlier stop that opened again and a
/// storyboard approval that lapsed.
pub(crate) fn status_move(
    state: &kino_store::AgentState,
    video: &crate::brief_save::Video,
    stop: Option<&str>,
) -> (String, String, Option<Value>) {
    use crate::brief_save::{direction_line, next_move, reply_count};
    let latest = state
        .stops
        .iter()
        .rev()
        .find(|round| round["kind"] != "critique" || round["status"] == "waiting");
    let Some(round) = latest else {
        let (step, call) = next_move(state, video, stop);
        return (direction_line(state), step, call);
    };
    let (count, _, _, _) = reply_count(state);
    let kind = round["kind"].as_str().unwrap_or("");
    let ask =
        |kind: &str| json!({ "tool": "notes", "input": { "action": "checkpoint", "id": kind } });
    let is_board = kind == "board";
    let (check_first, check_then) = if is_board {
        ("", "")
    } else {
        ("check, ", "check, then ")
    };
    let check_then_ask = || {
        let call = if is_board {
            ask(kind)
        } else {
            json!({ "tool": "check", "input": { "fix": "auto" } })
        };
        (format!("{check_then}ask {kind} again"), Some(call))
    };
    let onward = || {
        if stop == Some("board") {
            (
                "ask board, then follow the plan".to_string(),
                Some(ask("board")),
            )
        } else {
            next_move(state, video, None)
        }
    };
    let status = round["status"].as_str().unwrap_or("");
    // The original's answer object, or this app's flat readAs (stop_answer.rs).
    let read = round["answer"]["read_as"]
        .as_str()
        .or_else(|| round["readAs"].as_str());
    let (words, (step, call)) = match status {
        "waiting" => {
            let at: String = round["askedAt"]
                .as_str()
                .unwrap_or("")
                .chars()
                .skip(11)
                .take(5)
                .collect();
            let answer = json!({ "tool": "notes", "input": { "action": "answer", "id": round["id"], "rev": round["rev"], "words": "<their reply, word for word>", "read_as": "approve" } });
            (
                format!("waiting since {at}"),
                ("end your turn until they answer".to_string(), Some(answer)),
            )
        }
        "lapsed" => ("lapsed".to_string(), check_then_ask()),
        // A redo (this app stores it as rejected).
        "rejected" | "answered" if status == "rejected" || read == Some("redo") => {
            let fix = json!({ "tool": "edit", "input": { "ops": [{ "op": "update_layer", "layer": "<the layer they named>", "properties": { "<field>": "<new value>" } }] } });
            (
                "redo".to_string(),
                (
                    format!("fix what they named, {check_first}ask {kind} again"),
                    Some(fix),
                ),
            )
        }
        // Reopened by the person (this app stores it as cleared).
        "reopened" | "cleared" => ("reopened".to_string(), check_then_ask()),
        _ => {
            let words = if status == "allowed" {
                if round["allowedBy"] == "chat" {
                    "allowed in chat"
                } else {
                    "allowed"
                }
            } else {
                match read {
                    Some("stop asking") => "allowed in chat",
                    Some("approve with notes") => "approved (notes)",
                    _ if status == "approved_with_notes" => "approved (notes)",
                    _ => "approved",
                }
            };
            (words.to_string(), onward())
        }
    };
    let id = round["id"].as_str().unwrap_or("");
    let direction = format!(
        "direction: {id} {kind} {words} \u{b7} replies {count}/{}",
        crate::brief::REPLY_LIMIT
    );
    (direction, step, call)
}

/// Execute the `status` verb (strictly read-only on `store.json`).
pub async fn handle_status(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let Some(project_id) = resolve_target_project(svc, input, caller) else {
        return list_projects_summary(svc).await;
    };

    let Some(entry) = svc.store().get_project_readonly(&project_id).await? else {
        if input.get("project").is_none() && input.get("projectId").is_none() {
            let _ = svc.current_project().clear_if(&project_id);
            return list_projects_summary(svc).await;
        }
        return Err(AgentError::NotFound(format!(
            "Project \"{project_id}\" not found."
        )));
    };

    let doc = &entry.document;
    let state = svc.agent_state().read(&project_id).await?;
    let codes = assign_codes(&state.codes, doc, &Default::default());
    let saved_focus = state.extra.get("focus").and_then(Value::as_str);
    let requested_scene = input
        .get("scene")
        .or_else(|| input.get("sceneId"))
        .and_then(Value::as_str);
    let focus = select_scene(doc, &codes, requested_scene, saved_focus)?;

    let page = input
        .get("page")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .max(1) as usize;
    let full = input.get("full").and_then(Value::as_bool).unwrap_or(false);

    // Quick data-only quality summary cached by (project_id, revision, scene_id).
    let facts = crate::check_facts::gather(svc, &project_id, doc, &state, None);
    let report = svc
        .cached_data_check(&project_id, entry.revision, doc, focus, None, &facts)
        .ok();
    let (err_count, warn_count) = report
        .as_ref()
        .map(|r| (r.counts.error, r.counts.warn))
        .unwrap_or((0, 0));

    let total_layers: usize = doc.scenes.iter().map(|s| s.layers.len()).sum();
    let total_anims: usize = doc
        .scenes
        .iter()
        .map(|s| {
            s.background_animations.len()
                + s.layers.iter().map(|l| l.animations.len()).sum::<usize>()
        })
        .sum();
    let open_notes = state
        .notes
        .iter()
        .filter(|n| {
            n.get("status")
                .and_then(Value::as_str)
                .is_none_or(|s| s == "open")
        })
        .count();

    let hold = svc.dashboard_state().hold();
    let pending_approvals = svc
        .dashboard_state()
        .approvals(Some(&project_id))
        .into_iter()
        .filter(|a| a.status == "pending")
        .collect::<Vec<_>>();
    let active_renders: Vec<Value> = {
        let jobs = svc.render_jobs().read().await;
        jobs.values()
            .filter(|j| {
                j.get("projectId").and_then(Value::as_str) == Some(project_id.as_str())
                    && matches!(
                        j.get("status").and_then(Value::as_str),
                        Some("queued" | "running")
                    )
            })
            .cloned()
            .collect()
    };

    let waiting = waiting_stop(&state);
    let stop_line = stops_summary(&state);
    let brief_check = brief_checklist(&state);
    let board_pace = board_pace_summary(doc);

    let focus_code = code_of(&focus.id, &codes).unwrap_or(&focus.id).to_string();
    let fps_display = doc
        .fps
        .map(|f| format!("{:.2}", f.as_f64()))
        .unwrap_or_else(|| "30".to_string());

    let mut lines = Vec::new();
    lines.push(format!(
        "{} ({}) rev {} | {}x{} @ {}fps | {:.2}s",
        doc.name,
        doc.id,
        entry.revision,
        focus.width.round() as i64,
        focus.height.round() as i64,
        fps_display.trim_end_matches(".00"),
        focus.duration
    ));
    lines.push(format!(
        "scenes: {} (focus {} '{}') | layers: {} | animations: {} | checks: {} errors, {} warnings",
        doc.scenes.len(),
        focus_code,
        focus.name,
        total_layers,
        total_anims,
        err_count,
        warn_count
    ));

    if hold.on {
        lines.push(
            "HOLD: agent writes are paused by the person; read-only verbs still work.".to_string(),
        );
    }
    if let Some(sl) = &stop_line {
        lines.push(sl.clone());
    }
    if !pending_approvals.is_empty() {
        lines.push(format!(
            "awaiting approval: {}",
            pending_approvals
                .iter()
                .take(5)
                .map(|a| format!("{} {}", a.id, a.summary))
                .collect::<Vec<_>>()
                .join("; ")
        ));
    }
    if !active_renders.is_empty() {
        lines.push(format!("renders running: {}", active_renders.len()));
    }
    if open_notes > 0 {
        lines.push(format!("open notes: {open_notes}"));
    }

    // Active scene layer list (paginated unless full=true).
    let per_page = if full {
        focus.layers.len().max(1)
    } else {
        LAYERS_PER_PAGE
    };
    let total_pages = focus.layers.len().div_ceil(per_page).max(1);
    let clamped_page = page.min(total_pages);
    let start_idx = (clamped_page - 1) * per_page;
    let end_idx = (start_idx + per_page).min(focus.layers.len());

    if focus.layers.is_empty() {
        lines.push("  (no layers yet)".to_string());
    } else {
        let mut layer_rows = Vec::new();
        for layer in &focus.layers[start_idx..end_idx] {
            let code = code_of(&layer.id, &codes).unwrap_or(&layer.id);
            let vis = if layer.visible { "" } else { " [hidden]" };
            let text_preview = if !layer.text.is_empty() {
                let preview: String = layer.text.chars().take(36).collect();
                format!(" \"{preview}\"")
            } else {
                String::new()
            };
            let anim_tag = if !layer.animations.is_empty() {
                format!(" ({} anim)", layer.animations.len())
            } else {
                String::new()
            };
            layer_rows.push(format!(
                "  {code} {} '{}' {:.0},{:.0} {:.0}x{}{}{}{}",
                layer.layer_type.as_str(),
                layer.name,
                layer.x,
                layer.y,
                layer.width,
                layer.height.round() as i64,
                text_preview,
                anim_tag,
                vis
            ));
        }
        lines.extend(layer_rows);
        if total_pages > 1 && !full {
            lines.push(format!(
                "  page {clamped_page}/{total_pages} (pass page={} or full=true for more)",
                clamped_page + 1
            ));
        }
    }

    // What to do next (the original's directionLines and nextMove): the brief's questions and
    // playback, then the idea before the template (the order: their message, the references and
    // their study, treatments), then the board stop and the build. Building before the order is
    // done is refused (order_needed).
    let settings = svc.dashboard_state().settings();
    let stop = crate::order::board_gate(&state, &settings, caller, doc, doc.board.is_some())
        .map(|_| "board");
    let picture = crate::order::ProjectFiles {
        svc,
        project_id: &project_id,
    };
    let video = crate::brief_save::Video {
        doc: Some(doc.as_ref()),
        picture: &picture,
    };
    let (direction, step, call) = status_move(&state, &video, stop);
    lines.push(direction);
    lines.push(format!("step: {step}"));
    // Past the build: every gate left before the final render (service-check.mjs status toFinal).
    if let Some(line) = crate::final_gates::status_to_final_line(
        svc,
        &project_id,
        entry.revision,
        doc,
        (&state, &settings),
        &facts,
    ) {
        lines.push(line);
    }
    // The deck (service-deck.mjs deckFor): dealt here when due, saved by the service's one write.
    let deck = crate::deck_notes::deck_for(svc, &project_id, doc, &state).await;
    if let Some(deck) = &deck {
        lines.push(crate::deck_notes::deck_status_line(&deck.deck, &deck.basis));
    }
    let next = if hold.on {
        "Wait for the person to release hold, or run `inspect` / `check`.".to_string()
    } else if let Some(stop) = &waiting {
        format!(
            "Waiting on stop {} ({}). Wait for approval or answer it.",
            stop.id,
            stop.kind.as_str()
        )
    } else if let Some(call) = &call {
        crate::brief_save::call_text(call)
    } else if focus.layers.is_empty() {
        "edit {ops:[{op:\"recipe\", name:\"headline-reveal\", title:\"Hello\"}]}".to_string()
    } else if err_count > 0 {
        "check {fix:\"auto\"} to fix quality errors".to_string()
    } else {
        "look {mode:\"sheet\"} or render {format:\"mp4\"}".to_string()
    };

    let mut data = json!({
        "project": doc.id,
        "name": doc.name,
        "rev": entry.revision,
        "focus": ref_name(&focus.id, &codes),
        "focusSceneId": focus.id,
        "focusCode": focus_code,
        "counts": {
            "scenes": doc.scenes.len(),
            "layers": total_layers,
            "animations": total_anims,
            "openNotes": open_notes,
            "pendingApprovals": pending_approvals.len(),
            "activeRenders": active_renders.len(),
            "errors": err_count,
            "warnings": warn_count,
        },
        "held": hold.on,
        "waitingStop": waiting.as_ref().map(|s| &s.id),
        "step": step,
        "brief": brief_check,
        "board": board_pace,
        "page": clamped_page,
        "totalPages": total_pages,
        "recentRenders": active_renders,
    });
    if let Some(deck) = deck.filter(|deck| deck.fresh) {
        data[crate::deck_notes::DEALT_KEY] = deck.deck;
    }

    Ok(ToolResponse::ok(data, lines.join("\n")).with_next(next))
}

async fn list_projects_summary(svc: &AgentService) -> Result<ToolResponse, AgentError> {
    let projects = svc.store().list_projects().await?;
    if projects.is_empty() {
        let text = "No projects yet. Create one with project {action:\"new\", name:\"My Video\"}."
            .to_string();
        return Ok(ToolResponse::ok(json!({ "projects": [] }), text)
            .with_next("project {action:\"new\", name:\"My Video\"}"));
    }
    let mut lines = vec![format!(
        "{} (none open; pass project=\"<id>\" or run project {{action:\"open\", id}})",
        plural(projects.len(), "project")
    )];
    for p in projects.iter().take(30) {
        let updated = p
            .updated_at
            .get(..16)
            .unwrap_or(&p.updated_at)
            .replace('T', " ");
        lines.push(format!(
            "  {} '{}' ({}, rev {}, updated {})",
            p.id,
            p.name,
            plural(p.scene_count, "scene"),
            p.revision,
            updated
        ));
    }
    if projects.len() > 30 {
        lines.push(format!("  +{} more", projects.len() - 30));
    }
    let summary: Vec<Value> = projects
        .iter()
        .map(|p| {
            json!({
                "id": p.id,
                "name": p.name,
                "sceneCount": p.scene_count,
                "rev": p.revision,
                "updatedAt": p.updated_at,
            })
        })
        .collect();

    Ok(
        ToolResponse::ok(json!({ "projects": summary }), lines.join("\n"))
            .with_next(format!("status {{project:\"{}\"}}", projects[0].id)),
    )
}
