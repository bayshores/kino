//! Every gate a final render still needs, as the original's finalGates and toFinalLine
//! (service-next.mjs), in the order that redoes the least work: a waiting stop, the direction
//! lock, the needs, the stops the settings still ask, the critic round offered once, the check's
//! open findings and the saved references. After the last stop passes on a built video, the
//! answer ends with them as one line (finalGatesLine): "to final: 1) ... N) render final".
//!
//! Not ported: the references gate's two later cases (references saved after the first build,
//! and the person's judge picking the references): this app keeps no firstBuild or judge rounds.
//! The check's own "to final:" line and the render refusal's "A final render still needs:" list
//! (withOpenGates) are not shown yet. Speech without footage does not count for needs_unchecked,
//! as at the needs gate.

use kino_quality::blocks_final;
use kino_schema::{DashboardSettings, Document, LayerType, Scene};
use kino_store::AgentState;
use kino_text::FontRegistry;

use crate::AgentService;
use crate::stage_media::StageMedia;

/// The scenes a final render of the whole video renders: not components, not other variants.
fn whole_scenes(doc: &Document) -> Vec<&Scene> {
    doc.scenes
        .iter()
        .filter(|scene| {
            !scene.is_component
                && scene
                    .variant
                    .as_ref()
                    .is_none_or(|variant| variant.of == scene.id)
        })
        .collect()
}

/// The video has something to render beside its sound (hasLayers).
fn has_layers(doc: &Document) -> bool {
    doc.scenes.iter().any(|scene| {
        !scene.is_component
            && scene
                .layers
                .iter()
                .any(|layer| layer.layer_type != LayerType::Audio)
    })
}

fn waived(doc: &Document, code: &str, scene: &Scene) -> bool {
    doc.check_waivers
        .iter()
        .flatten()
        .any(|waiver| waiver.code == code && (waiver.target == "*" || waiver.target == scene.id))
}

/// The final render's open gates as (code, words), in the original's order. The check reads the
/// full check this revision kept, else the data rules (kept per revision too).
pub(crate) fn final_gates(
    svc: &AgentService,
    project_id: &str,
    revision: u64,
    doc: &Document,
    state: &AgentState,
    settings: &DashboardSettings,
) -> Result<Vec<(&'static str, String)>, crate::AgentError> {
    let whole = whole_scenes(doc);
    let mut gates: Vec<(&'static str, String)> = Vec::new();
    let waiting = state
        .stops
        .iter()
        .rev()
        .find(|round| round["status"] == "waiting");
    if let Some(round) = waiting {
        let id = round["id"].as_str().unwrap_or("");
        gates.push(("stops_open", format!("{id} waits: end your turn")));
    }
    let layers = doc.scenes.iter().map(|scene| scene.layers.len()).sum();
    if crate::direction_lock::lock_needed(state, Some(doc), layers).is_some() {
        gates.push((
            "direction_needed",
            "notes brief (lock the direction)".to_string(),
        ));
    }
    let needs_waived = whole
        .iter()
        .any(|scene| waived(doc, crate::needs::NEEDS_WAIVER, scene));
    if !whole.is_empty() && !needs_waived {
        let open = crate::needs::open_needs(state);
        if !open.is_empty() {
            let ids: Vec<&str> = open
                .iter()
                .map(|need| need["id"].as_str().unwrap_or(""))
                .collect();
            gates.push(("needs_open", format!("notes needs ({})", ids.join(" "))));
        } else if !crate::needs::needs_checked(state)
            && crate::viewer::has_brief(state)
            && whole.iter().any(|scene| {
                scene.duration >= crate::needs::NEEDS_UNCHECKED_UNDER
                    && crate::needs::has_footage(scene)
            })
        {
            gates.push((
                "needs_unchecked",
                "notes needs (check the material)".to_string(),
            ));
        }
    }
    let waiting_kind = waiting.and_then(|round| round["kind"].as_str());
    let stops: Vec<&str> = crate::order::open_stops(state, settings, doc)
        .into_iter()
        .map(|(kind, _)| kind)
        .filter(|kind| Some(*kind) != waiting_kind)
        .collect();
    if !stops.is_empty() {
        gates.push((
            "stops_open",
            format!("notes checkpoint {}", stops.join(", ")),
        ));
    }
    if whole
        .iter()
        .any(|scene| crate::critique::critique_offered(state, doc, scene, revision))
    {
        gates.push((
            "critique_needed",
            "look critique, a fresh subagent, notes critique (offered once; the render does not wait on it)".to_string(),
        ));
    }
    let real = crate::critique::real_edit(state, doc);
    let mut fonts = FontRegistry::with_bundled();
    StageMedia::new(svc.media()).register_fonts(&mut fonts, doc);
    let facts = crate::check_facts::gather(svc, project_id, doc, state, Some(&fonts));
    let mut blocking = 0;
    let mut rules: Vec<String> = Vec::new();
    for scene in &whole {
        let report = match svc.cached_full_check(project_id, revision, &scene.id, None, &facts) {
            Some(report) => report,
            None => svc.cached_data_check(project_id, revision, doc, scene, None, &facts)?,
        };
        for finding in report.findings.iter().filter(|f| blocks_final(f, real)) {
            blocking += 1;
            if !rules.contains(&finding.rule) {
                rules.push(finding.rule.clone());
            }
        }
    }
    if blocking > 0 {
        rules.truncate(3);
        gates.push((
            "check_failed",
            format!(
                "check fix:\"auto\", then fix {} ({})",
                crate::viewer::plural(blocking, "finding"),
                rules.join(", ")
            ),
        ));
    }
    let references_waived = whole
        .iter()
        .all(|scene| waived(doc, crate::references::REFERENCE_WAIVER, scene));
    if !whole.is_empty()
        && !references_waived
        && crate::references::saved_refs(state).saved.is_empty()
        && whole
            .iter()
            .any(|scene| scene.duration >= crate::references::REFERENCE_SKIP_UNDER)
    {
        gates.push((
            "reference_needed",
            format!(
                "library inspire (save {}; the final render runs look versus)",
                crate::references::REFERENCES_WANTED
            ),
        ));
    }
    Ok(gates)
}

/// The gates as one line: "to final: 1) notes needs (M1) 2) render final".
pub(crate) fn to_final_line(gates: &[(&'static str, String)]) -> String {
    let steps: Vec<String> = gates
        .iter()
        .map(|(_, words)| words.as_str())
        .chain(["render final"])
        .enumerate()
        .map(|(index, words)| format!("{}) {words}", index + 1))
        .collect();
    format!("to final: {}", steps.join(" "))
}

/// After a stop answer that passed (finalGatesLine): on a built video that is not in the Trash
/// and has no stop left open, every gate left before the final render, at once; else "".
pub(crate) fn final_gates_line(
    svc: &AgentService,
    project_id: &str,
    project: Option<&kino_store::ReadonlyProjectEntry>,
    state: &AgentState,
    settings: &DashboardSettings,
) -> String {
    let Some(project) = project else {
        return String::new();
    };
    let doc = project.document.as_ref();
    if project.trashed_at.is_some()
        || !has_layers(doc)
        || !crate::order::open_stops(state, settings, doc).is_empty()
    {
        return String::new();
    }
    final_gates(svc, project_id, project.revision, doc, state, settings)
        .map(|gates| to_final_line(&gates))
        .unwrap_or_default()
}
