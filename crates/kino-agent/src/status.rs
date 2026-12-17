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

    // The idea before the template (the original's orderStep): the person's message, then the
    // references and their study. Building before it is refused (order_needed).
    let order = crate::order::order_steps(&state, doc, true)
        .into_iter()
        .next();
    if let Some(step) = &order {
        lines.push(format!("step: {}", step.step));
    }
    let next = if hold.on {
        "Wait for the person to release hold, or run `inspect` / `check`.".to_string()
    } else if let Some(stop) = &waiting {
        format!(
            "Waiting on stop {} ({}). Wait for approval or answer it.",
            stop.id,
            stop.kind.as_str()
        )
    } else if let Some(step) = &order {
        step.call_text()
    } else if focus.layers.is_empty() {
        "edit {ops:[{op:\"recipe\", name:\"headline-reveal\", title:\"Hello\"}]}".to_string()
    } else if err_count > 0 {
        "check {fix:\"auto\"} to fix quality errors".to_string()
    } else {
        "look {mode:\"sheet\"} or render {format:\"mp4\"}".to_string()
    };

    let data = json!({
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
        "step": order.as_ref().map(|s| &s.step),
        "brief": brief_check,
        "board": board_pace,
        "page": clamped_page,
        "totalPages": total_pages,
        "recentRenders": active_renders,
    });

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
