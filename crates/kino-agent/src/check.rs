//! `check` verb: runs the 155-rule `kino_quality` suite with optional `GpuFrameProvider` pixel
//! rules, `scope`, `rules` filtering, compact finding summaries, and optional `autoFix`.
//!
//! Strictly read-only on `store.json` unless `autoFix: true` is passed and produces safe fix ops.

use std::sync::Arc;

use kino_ops::{OperationContext, apply_operations};
use kino_quality::{
    CheckContext, CheckOptions, CheckReport, CheckViewOptions, Finding, Severity, check_document,
    check_scene, create_check_view, fix_ops_for,
};
use kino_render_gpu::GpuFrameProvider;
use kino_schema::Document;
use kino_store::UpdateProjectOptions;
use kino_text::FontRegistry;
use serde_json::{Value, json};

use crate::AgentService;
use crate::refs::{RefKind, RefResolver, assign_codes, code_of};
use crate::stage_media::StageMedia;
use crate::types::{AgentError, CallerContext, ToolResponse};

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

fn format_finding(f: &Finding, codes: &kino_store::AgentCodes) -> Value {
    let target = f
        .item_id
        .as_deref()
        .or(f.layer_id.as_deref())
        .map(|id| code_of(id, codes).unwrap_or(id).to_string());
    json!({
        "rule": f.rule,
        "severity": f.severity.as_str(),
        "target": target,
        "at": f.at,
        "message": f.message,
        "measured": f.measured,
        "required": f.required,
        "hasFix": f.fix.is_some(),
        "finalGate": f.final_gate,
    })
}

fn run_reports(
    doc: &Document,
    scene_id: Option<&str>,
    options: &CheckOptions,
    fonts: &FontRegistry,
    gpu_provider: Option<&GpuFrameProvider>,
) -> Result<Vec<CheckReport>, AgentError> {
    let mut ctx = CheckContext {
        output_fps: doc.fps.map(|f| f.as_f64()).unwrap_or(30.0),
        real_edit: doc.scenes.iter().any(|s| !s.layers.is_empty()),
        fonts: Some(fonts),
        ..CheckContext::default()
    };
    if let Some(provider) = gpu_provider {
        ctx.frame_provider = Some(provider);
    }

    if let Some(sid) = scene_id {
        let scene = doc
            .scenes
            .iter()
            .find(|s| s.id == sid)
            .ok_or_else(|| AgentError::NotFound(format!("Scene \"{sid}\" not found.")))?;
        let report = check_scene(doc, scene, options, &ctx)
            .map_err(|e| AgentError::Internal(format!("Quality check failed: {e}")))?;
        Ok(vec![report])
    } else {
        check_document(doc, options, &ctx)
            .map_err(|e| AgentError::Internal(format!("Quality check failed: {e}")))
    }
}

/// Execute the `check` verb.
pub async fn handle_check(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let project_id = resolve_project_id(svc, input, caller)?;
    let entry = svc
        .store()
        .get_project_readonly(&project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;

    let mut doc = (*entry.document).clone();
    let mut rev = entry.revision;
    let state = svc.agent_state().read(&project_id).await?;
    let codes = assign_codes(&state.codes, &doc, &Default::default());
    let resolver = RefResolver::new(&doc, &codes);

    let scope = input
        .get("scope")
        .and_then(Value::as_str)
        .unwrap_or("scene")
        .trim()
        .to_ascii_lowercase();
    let requested_scene = input
        .get("scene")
        .or_else(|| input.get("sceneId"))
        .and_then(Value::as_str);

    let target_scene_id = if scope == "all" || scope == "document" || scope == "project" {
        None
    } else if let Some(req) = requested_scene {
        let sid = resolver
            .resolve(req, RefKind::Scene)
            .map_err(|e| AgentError::NotFound(e.message))?;
        Some(sid)
    } else {
        let saved_focus = state.extra.get("focus").and_then(Value::as_str);
        saved_focus
            .and_then(|fid| {
                doc.scenes
                    .iter()
                    .find(|s| s.id == fid)
                    .map(|s| s.id.clone())
            })
            .or_else(|| doc.scenes.first().map(|s| s.id.clone()))
    };

    let rule_filter: Option<Vec<String>> = input
        .get("rules")
        .or_else(|| input.get("codes"))
        .and_then(|v| match v {
            Value::Array(arr) => Some(
                arr.iter()
                    .filter_map(Value::as_str)
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect(),
            ),
            Value::String(s) => Some(
                s.split(',')
                    .map(|part| part.trim().to_string())
                    .filter(|part| !part.is_empty())
                    .collect(),
            ),
            _ => None,
        });

    let want_pixels = input
        .get("pixels")
        .and_then(Value::as_bool)
        .unwrap_or(false);
    let auto_fix = input
        .get("autoFix")
        .or_else(|| input.get("auto_fix"))
        .and_then(Value::as_bool)
        .unwrap_or(false)
        || input
            .get("fix")
            .and_then(Value::as_str)
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("auto"));
    let limit = input
        .get("limit")
        .and_then(Value::as_u64)
        .unwrap_or(25)
        .clamp(1, 100) as usize;

    let media = Arc::new(StageMedia::new(svc.media()));
    let mut fonts = FontRegistry::with_bundled();
    media.register_fonts(&mut fonts, &doc);
    let mut pixel_note: Option<String> = None;
    let gpu_provider = if want_pixels {
        match media.compositor(&doc) {
            Ok(compositor) => Some(
                GpuFrameProvider::with_compositor(doc.clone(), compositor)
                    .with_external(Arc::clone(&media) as _),
            ),
            Err(err) => {
                pixel_note = Some(format!(
                    "pixel checks skipped (GPU adapter unavailable: {err})"
                ));
                None
            }
        }
    } else {
        None
    };

    let options = CheckOptions {
        codes: rule_filter.clone(),
        pixels: gpu_provider.is_some(),
        sample_fps: input.get("fps").and_then(Value::as_f64),
        reuse_still: true,
    };

    let mut reports = if !options.pixels
        && options.codes.is_none()
        && let Some(sid) = target_scene_id.as_deref()
        && let Some(scene) = doc.scenes.iter().find(|s| s.id == sid)
    {
        vec![svc.cached_data_check(&project_id, rev, &doc, scene, options.sample_fps)?]
    } else {
        run_reports(
            &doc,
            target_scene_id.as_deref(),
            &options,
            &fonts,
            gpu_provider.as_ref(),
        )?
    };

    // Optional `autoFix`: collect safe auto-fix ops and apply them atomically.
    let mut applied_fixes = 0usize;
    if auto_fix {
        let mut fix_ops: Vec<Value> = Vec::new();
        for report in &reports {
            let view_opts = CheckViewOptions {
                fps: options.sample_fps,
                reuse: true,
                fonts: Some(&fonts),
            };
            if let Ok(view) = create_check_view(&doc, &report.scene_id, &view_opts) {
                for finding in &report.findings {
                    if let Some(fix_spec) = &finding.fix {
                        let suggestion = fix_ops_for(fix_spec, finding, &view, &doc);
                        if suggestion.auto && !suggestion.ops.is_empty() {
                            fix_ops.extend(suggestion.ops);
                        }
                    }
                }
            }
        }

        if !fix_ops.is_empty() {
            let op_ctx = OperationContext::default();
            if let Ok(applied) = apply_operations(&doc, &fix_ops, &op_ctx) {
                applied_fixes = fix_ops.len();
                let updated = svc
                    .store()
                    .update_project(
                        &project_id,
                        applied.document,
                        rev,
                        UpdateProjectOptions::with_ops_merge(),
                    )
                    .await?;
                doc = updated.entry.document;
                rev = updated.entry.revision;
                // Re-run data checks after auto-fix to show remaining issues.
                let rerun_opts = CheckOptions {
                    codes: rule_filter,
                    pixels: false,
                    sample_fps: options.sample_fps,
                    reuse_still: true,
                };
                reports = run_reports(&doc, target_scene_id.as_deref(), &rerun_opts, &fonts, None)?;
            }
        }
    }

    let total_errors: usize = reports.iter().map(|r| r.counts.error).sum();
    let total_warns: usize = reports.iter().map(|r| r.counts.warn).sum();
    let total_infos: usize = reports.iter().map(|r| r.counts.info).sum();
    let total_waived: usize = reports.iter().map(|r| r.counts.waived).sum();
    let final_blocked = reports.iter().any(|r| r.final_render_blocked);

    let mut all_findings: Vec<&Finding> = reports.iter().flat_map(|r| r.findings.iter()).collect();
    all_findings.sort_by_key(|f| match f.severity {
        Severity::Error => 0,
        Severity::Warn => 1,
        Severity::Info => 2,
    });

    let mut lines = Vec::new();
    let fix_note = if applied_fixes > 0 {
        format!(" | auto-fixed {applied_fixes} op(s), now rev {rev}")
    } else {
        String::new()
    };
    lines.push(format!(
        "check {} (rev {}): {} error(s), {} warning(s), {} info, {} waived{fix_note}",
        doc.id, rev, total_errors, total_warns, total_infos, total_waived
    ));
    if let Some(note) = &pixel_note {
        lines.push(format!("  note: {note}"));
    }
    for f in all_findings.iter().take(limit) {
        let target = f
            .item_id
            .as_deref()
            .or(f.layer_id.as_deref())
            .map(|id| format!(" [{}]", code_of(id, &codes).unwrap_or(id)))
            .unwrap_or_default();
        let at_str = f.at.map(|t| format!(" @{t:.2}s")).unwrap_or_default();
        lines.push(format!(
            "  {} {}{target}{at_str}: {}",
            f.severity.as_str(),
            f.rule,
            f.message
        ));
    }
    if all_findings.len() > limit {
        lines.push(format!("  +{} more finding(s)", all_findings.len() - limit));
    }

    let next = if total_errors > 0 {
        "Fix errors with `edit` or run `check {autoFix:true}`.".to_string()
    } else if total_warns > 0 {
        "Review warnings or inspect with `look {mode:\"sheet\"}`.".to_string()
    } else {
        "Checks clean. Preview with `look {mode:\"sheet\"}` or export with `render`.".to_string()
    };

    let compact_findings: Vec<Value> = all_findings
        .iter()
        .take(limit)
        .map(|f| format_finding(f, &codes))
        .collect();

    let data = json!({
        "project": doc.id,
        "rev": rev,
        "scope": scope,
        "pixels": gpu_provider.is_some(),
        "appliedFixes": applied_fixes,
        "finalRenderBlocked": final_blocked,
        "counts": {
            "error": total_errors,
            "warn": total_warns,
            "info": total_infos,
            "waived": total_waived,
        },
        "findings": compact_findings,
        "totalFindings": all_findings.len(),
        "note": pixel_note,
    });

    Ok(ToolResponse::ok(data, lines.join("\n")).with_next(next))
}
