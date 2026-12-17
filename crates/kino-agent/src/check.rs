//! `check` verb: runs the 155-rule `kino_quality` suite with optional `GpuFrameProvider` pixel
//! rules, `scope`, `rules` filtering, compact finding summaries, and optional `autoFix`.
//!
//! Strictly read-only on `store.json` unless `autoFix: true` is passed and produces safe fix ops.

use std::sync::Arc;

use kino_ops::{OperationContext, apply_operations};
use kino_quality::{
    CheckContext, CheckOptions, CheckReport, CheckViewOptions, Finding, Severity, blocks_final,
    check_scene, create_check_view, fix_ops_for,
};
use kino_render_gpu::GpuFrameProvider;
use kino_schema::{Document, Scene};
use kino_store::UpdateProjectOptions;
use kino_text::FontRegistry;
use serde_json::{Value, json};

use crate::AgentService;
use crate::check_facts::{self, CheckFacts};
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

pub(crate) fn run_reports(
    doc: &Document,
    scene_id: Option<&str>,
    options: &CheckOptions,
    fonts: &FontRegistry,
    gpu_provider: Option<&GpuFrameProvider>,
    facts: &CheckFacts,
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

    let scenes: Vec<&Scene> = match scene_id {
        Some(sid) => vec![
            doc.scenes
                .iter()
                .find(|s| s.id == sid)
                .ok_or_else(|| AgentError::NotFound(format!("Scene \"{sid}\" not found.")))?,
        ],
        None => doc.scenes.iter().collect(),
    };
    // The facts are per scene: the brief's length, deck and asks belong to the video scene only.
    scenes
        .into_iter()
        .map(|scene| {
            facts.apply(&mut ctx, &scene.id);
            check_scene(doc, scene, options, &ctx)
                .map_err(|e| AgentError::Internal(format!("Quality check failed: {e}")))
        })
        .collect()
}

/// Most fixes tried in one `autoFix` call (each trial is one data check of the scene).
const MAX_FIX_TRIALS: usize = 12;

/// What a finding is: its rule and the thing it is about.
fn finding_key(f: &Finding) -> (String, Option<String>) {
    (
        f.rule.clone(),
        f.item_id.clone().or_else(|| f.layer_id.clone()),
    )
}

fn severity_rank(severity: Severity) -> u8 {
    match severity {
        Severity::Error => 0,
        Severity::Warn => 1,
        Severity::Info => 2,
    }
}

/// A fix op with its `op` name also under `type` and the scene it fixes under `sceneId`
/// (what `kino_ops::apply_operations` reads).
fn canonical_fix_op(op: &Value, scene_id: &str) -> Value {
    let mut op = op.clone();
    if let Some(map) = op.as_object_mut() {
        if !map.contains_key("type")
            && let Some(name) = map.get("op").cloned()
        {
            map.insert("type".to_string(), name);
        }
        map.entry("sceneId").or_insert_with(|| json!(scene_id));
    }
    op
}

/// The document after the fixes that held up, how many ops those fixes hold, and each kept
/// fix's rule and the thing it was about.
pub(crate) struct FixTrial {
    pub document: Document,
    pub kept_ops: usize,
    pub kept: Vec<(String, Option<String>)>,
    /// The last scene's data check of `document` as it ends.
    pub report: Option<CheckReport>,
}

/// Try each safe auto-fix on a copy of `doc`. A fix is kept only when its finding is gone and
/// no new finding as bad or worse appeared (`backend/agent/quality-fixes.mjs`). A fix whose ops
/// include one named in `skip_ops` is not tried (compose {footage, match:false} keeps the
/// footage's own exposure, so match_references is left alone).
pub(crate) fn trial_fixes(
    doc: &Document,
    scene_ids: &[String],
    sample_fps: Option<f64>,
    fonts: &FontRegistry,
    facts: &CheckFacts,
    skip_ops: &[&str],
) -> FixTrial {
    let options = CheckOptions {
        codes: None,
        pixels: false,
        sample_fps,
        reuse_still: true,
    };
    let view_opts = CheckViewOptions {
        fps: sample_fps,
        reuse: true,
        fonts: Some(fonts),
    };
    let op_ctx = OperationContext::default();
    let mut current = doc.clone();
    let mut kept_ops = 0usize;
    let mut kept = Vec::new();
    let mut report = None;
    let mut tried = 0usize;
    for scene_id in scene_ids {
        let Ok(mut base) = run_reports(&current, Some(scene_id), &options, fonts, None, facts)
        else {
            continue;
        };
        let mut view = None;
        let Some(mut base) = base.pop() else {
            continue;
        };
        for finding in base.findings.clone() {
            if tried >= MAX_FIX_TRIALS {
                break;
            }
            let Some(spec) = &finding.fix else {
                continue;
            };
            // One view of the scene per version of it: a view takes about as long as a check.
            if view.is_none() {
                view = create_check_view(&current, scene_id, &view_opts).ok();
            }
            let Some(seen) = view.as_ref() else {
                continue;
            };
            let suggestion = fix_ops_for(spec, &finding, seen, &current);
            let skipped = suggestion.ops.iter().any(|op| {
                ["op", "type"].iter().any(|key| {
                    op.get(*key)
                        .and_then(Value::as_str)
                        .is_some_and(|name| skip_ops.contains(&name))
                })
            });
            if !suggestion.auto || suggestion.ops.is_empty() || skipped {
                continue;
            }
            tried += 1;
            // The fix writes `op`; the document engine reads `type`.
            let ops: Vec<Value> = suggestion
                .ops
                .iter()
                .map(|op| canonical_fix_op(op, scene_id))
                .collect();
            let Ok(applied) = apply_operations(&current, &ops, &op_ctx) else {
                continue;
            };
            let Ok(mut next) = run_reports(
                &applied.document,
                Some(scene_id),
                &options,
                fonts,
                None,
                facts,
            ) else {
                continue;
            };
            let Some(next) = next.pop() else {
                continue;
            };
            let before = base
                .findings
                .iter()
                .filter(|f| finding_key(f) == finding_key(&finding))
                .count();
            let after = next
                .findings
                .iter()
                .filter(|f| finding_key(f) == finding_key(&finding))
                .count();
            let known: Vec<_> = base.findings.iter().map(finding_key).collect();
            let worse = next.findings.iter().any(|f| {
                !known.contains(&finding_key(f))
                    && severity_rank(f.severity) <= severity_rank(finding.severity)
            });
            if after < before && !worse {
                current = applied.document;
                view = None;
                kept_ops += suggestion.ops.len();
                kept.push(finding_key(&finding));
                base = next;
            }
        }
        report = Some(base);
    }
    FixTrial {
        document: current,
        kept_ops,
        kept,
        report,
    }
}

/// Execute the `check` verb.
/// The final-render gate (service-render.mjs): no final render while a finding is open in the
/// scene: an error not fixed or waived, and in a real edit a warning that is not taste. A still
/// is held as a sketch is, by errors only. The words of the refusal, or `None` when nothing holds.
pub(crate) async fn final_render_blockers(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    doc: &Document,
    scene: &Scene,
    still: bool,
) -> Result<Option<String>, AgentError> {
    let state = svc.agent_state().read(project_id).await?;
    let codes = assign_codes(&state.codes, doc, &Default::default());
    let media = StageMedia::new(svc.media());
    let mut fonts = FontRegistry::with_bundled();
    media.register_fonts(&mut fonts, doc);
    let facts = check_facts::gather(svc, project_id, doc, &state, Some(&fonts));
    let report = svc.cached_data_check(project_id, rev, doc, scene, None, &facts)?;
    let real = !still && doc.scenes.iter().any(|s| !s.layers.is_empty());
    let mut blocking: Vec<&Finding> = report
        .findings
        .iter()
        .filter(|f| blocks_final(f, real))
        .collect();
    if blocking.is_empty() {
        return Ok(None);
    }
    blocking.sort_by_key(|f| severity_rank(f.severity));
    let scene_name = code_of(&scene.id, &codes).unwrap_or(&scene.id).to_string();
    let count = blocking.len();
    let mut lines = vec![format!(
        "{count} open finding{} in {scene_name} block a final render (fix each):",
        if count == 1 { "" } else { "s" }
    )];
    for f in blocking.iter().take(12) {
        let target = f
            .item_id
            .as_deref()
            .or(f.layer_id.as_deref())
            .map(|id| format!(" [{}]", code_of(id, &codes).unwrap_or(id)))
            .unwrap_or_default();
        lines.push(format!(
            "  {} {}{target}: {}",
            f.severity.as_str(),
            f.rule,
            f.message
        ));
    }
    if count > 12 {
        lines.push(format!("  +{} more", count - 12));
    }
    Ok(Some(lines.join("\n")))
}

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
    let mut facts = check_facts::gather(svc, &project_id, &doc, &state, Some(&fonts));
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
        vec![svc.cached_data_check(&project_id, rev, &doc, scene, options.sample_fps, &facts)?]
    } else {
        run_reports(
            &doc,
            target_scene_id.as_deref(),
            &options,
            &fonts,
            gpu_provider.as_ref(),
            &facts,
        )?
    };

    // Optional `autoFix`: try each safe fix on a copy first and keep only the ones that remove
    // a finding without adding a worse one, then save the kept fixes in one revision.
    let mut applied_fixes = 0usize;
    if auto_fix {
        let scene_ids: Vec<String> = reports.iter().map(|r| r.scene_id.clone()).collect();
        let trial = trial_fixes(&doc, &scene_ids, options.sample_fps, &fonts, &facts, &[]);
        if trial.kept_ops > 0 {
            applied_fixes = trial.kept_ops;
            let updated = svc
                .store()
                .update_project(
                    &project_id,
                    trial.document,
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
            // The media and the brief do not change with a fix; the video's length can.
            facts.remeasure_video(&doc);
            reports = run_reports(
                &doc,
                target_scene_id.as_deref(),
                &rerun_opts,
                &fonts,
                None,
                &facts,
            )?;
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
        "Fix errors with `edit` or run `check {fix:\"auto\"}`.".to_string()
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

    let mut data = json!({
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

    // A full check by the agent (no scene, every rule, pixels not turned off) is what a stop
    // shows and what makes a video built: it is saved for this revision, after any auto fixes,
    // in the call's one bookkeeping write (service.rs). The person's own checks are not.
    let full = requested_scene.is_none()
        && input.get("rules").or_else(|| input.get("codes")).is_none()
        && input.get("pixels").and_then(Value::as_bool) != Some(false);
    if full && (caller.channel != "desktop" || caller.approved.is_some()) {
        data[CHECKED_KEY] = checked_record(rev, total_errors, total_warns, &all_findings, caller);
    }
    Ok(ToolResponse::ok(data, lines.join("\n")).with_next(next))
}

/// The data key that carries a full check's record to the call's bookkeeping write, which takes
/// it out of the answer and saves it as the agent state's `checked`.
pub(crate) const CHECKED_KEY: &str = "checkedState";

/// What a full check saves (the original's saveChecked): its revision, open errors and warnings,
/// when, which client, and the 3 rules with the most open findings (`top`, left out when none).
fn checked_record(
    rev: u64,
    errors: usize,
    warnings: usize,
    findings: &[&Finding],
    caller: &CallerContext,
) -> Value {
    let mut by_rule: std::collections::BTreeMap<&str, usize> = Default::default();
    for finding in findings.iter().filter(|f| !f.waived) {
        if matches!(finding.severity, Severity::Error | Severity::Warn) {
            *by_rule.entry(finding.rule.as_str()).or_default() += 1;
        }
    }
    let mut top: Vec<(&str, usize)> = by_rule.into_iter().collect();
    top.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    top.truncate(3);
    let mut record = json!({
        "rev": rev,
        "errors": errors,
        "warnings": warnings,
        "at": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "client": caller.client,
    });
    if !top.is_empty() {
        record["top"] = json!(top);
    }
    record
}
