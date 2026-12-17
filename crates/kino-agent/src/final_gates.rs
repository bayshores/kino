//! Every gate a final render still needs, as the original's finalGates, toFinalLine and
//! withOpenGates (service-next.mjs), in the order that redoes the least work: a waiting stop, the
//! direction lock, the needs, the stops the settings still ask, the critic round offered once, the
//! check's open findings and the saved references. Each gate has the call that clears it. The
//! gates show as one line in three places: after the last stop passes on a built video
//! (finalGatesLine), in status once the video is built and checked ("to final: 1) ... N) render
//! final"), and after a final render's refusal ("A final render still needs: 1) words: call ...").
//!
//! References saved after the first build (`firstBuild`, kept by the edit that built first) ask
//! for the waiver. Not ported: the person's judge picking the references, as this app keeps no
//! judge rounds. The check gate's call is always check {fix:"auto"} (the original sends a fixable error's own
//! op as an edit). The refusal leaves out the style bible's font gap and the waived count.
//! Speech without footage does not count for needs_unchecked, as at the needs gate.

use kino_quality::blocks_final;
use kino_schema::{DashboardSettings, Document, LayerType, Scene};
use kino_store::AgentState;
use kino_text::FontRegistry;
use serde_json::{Value, json};

use crate::AgentService;
use crate::stage_media::StageMedia;

/// One open gate: its code, the words of the step, the call that clears it, and what the check's
/// counts line calls it (`named`, the original's gate.named; else its words).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Gate {
    pub code: &'static str,
    pub words: String,
    pub call: Option<Value>,
    pub named: Option<String>,
}

fn gate(code: &'static str, words: impl Into<String>, call: Option<Value>) -> Gate {
    Gate {
        code,
        words: words.into(),
        call,
        named: None,
    }
}

impl Gate {
    fn named(mut self, named: impl Into<String>) -> Self {
        self.named = Some(named.into());
        self
    }
}

fn call(tool: &str, input: Value) -> Option<Value> {
    Some(json!({ "tool": tool, "input": input }))
}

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
pub(crate) fn has_layers(doc: &Document) -> bool {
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

/// The final render's open gates, in the original's order. The check reads the full check this
/// revision kept, else the data rules (kept per revision too), read with the facts the caller
/// already gathered or, without them, facts gathered here with the project's fonts.
pub(crate) fn final_gates(
    svc: &AgentService,
    project_id: &str,
    revision: u64,
    doc: &Document,
    state: &AgentState,
    settings: &DashboardSettings,
    gathered: Option<&crate::check_facts::CheckFacts>,
) -> Result<Vec<Gate>, crate::AgentError> {
    gates_of(
        svc,
        project_id,
        revision,
        doc,
        (state, settings),
        gathered,
        true,
    )
}

/// final_gates, without the check gate when `with_check` is false (the check's own counts line
/// names its findings, and reads no report again for it).
fn gates_of(
    svc: &AgentService,
    project_id: &str,
    revision: u64,
    doc: &Document,
    (state, settings): (&AgentState, &DashboardSettings),
    gathered: Option<&crate::check_facts::CheckFacts>,
    with_check: bool,
) -> Result<Vec<Gate>, crate::AgentError> {
    let whole = whole_scenes(doc);
    let mut gates: Vec<Gate> = Vec::new();
    let waiting = state
        .stops
        .iter()
        .rev()
        .find(|round| round["status"] == "waiting");
    if let Some(round) = waiting {
        let id = round["id"].as_str().unwrap_or("");
        gates.push(gate(
            "stops_open",
            format!("{id} waits: end your turn"),
            call(
                "notes",
                json!({ "action": "answer", "id": id, "rev": round["rev"], "words": "<their reply, word for word>", "read_as": "approve" }),
            ),
        )
        .named(format!("the person's answer to {id} (end your turn)")));
    }
    let layers = doc.scenes.iter().map(|scene| scene.layers.len()).sum();
    if let Some((_, lock)) = crate::direction_lock::lock_needed(state, Some(doc), layers) {
        let left = crate::direction_lock::lock_left(state);
        gates.push(
            gate(
                "direction_needed",
                "notes brief (lock the direction)",
                Some(lock),
            )
            .named(format!("style bible: {}", left.join(", "))),
        );
    }
    let needs_waived = whole
        .iter()
        .any(|scene| waived(doc, crate::needs::NEEDS_WAIVER, scene));
    if !whole.is_empty() && !needs_waived {
        let open = crate::needs::open_needs(state);
        if let Some(first) = open.first() {
            let ids: Vec<&str> = open
                .iter()
                .map(|need| need["id"].as_str().unwrap_or(""))
                .collect();
            // The need's next call is written as text with placeholders: kept as that text.
            let next = crate::needs::need_next_call(first);
            gates.push(
                gate(
                    "needs_open",
                    format!("notes needs ({})", ids.join(" ")),
                    Some(json!({ "tool": "notes", "text": next })),
                )
                .named(format!("needs answered ({})", ids.join(" "))),
            );
        } else if !crate::needs::needs_checked(state)
            && crate::viewer::has_brief(state)
            && whole.iter().any(|scene| {
                scene.duration >= crate::needs::NEEDS_UNCHECKED_UNDER
                    && crate::needs::has_footage(scene)
            })
        {
            let subject = crate::order::is_subject_edit(state, doc);
            let treatments = state.brief.as_ref().and_then(|b| b.get("treatments"));
            gates.push(
                gate(
                    "needs_unchecked",
                    "notes needs (check the material)",
                    Some(crate::needs::needs_call(treatments, subject)),
                )
                .named("the material checked"),
            );
        }
    }
    let waiting_kind = waiting.and_then(|round| round["kind"].as_str());
    let open: Vec<(&str, Option<&Value>)> = crate::order::open_stops(state, settings, doc)
        .into_iter()
        .filter(|(kind, _)| Some(*kind) != waiting_kind)
        .collect();
    let stops: Vec<&str> = open.iter().map(|(kind, _)| *kind).collect();
    if let Some(first) = stops.first() {
        let words: Vec<String> = open
            .iter()
            .map(|(kind, round)| crate::order::open_words(kind, *round))
            .collect();
        gates.push(
            gate(
                "stops_open",
                format!("notes checkpoint {}", stops.join(", ")),
                call("notes", json!({ "action": "checkpoint", "id": first })),
            )
            .named(format!("stop {}", words.join(", "))),
        );
    }
    let offered = whole
        .iter()
        .find(|scene| crate::critique::critique_offered(state, doc, scene, revision));
    if let Some(scene) = offered {
        let mut input = json!({ "mode": "critique" });
        if doc.scenes.len() > 1 {
            input["scene"] = json!(scene.name);
        }
        gates.push(gate(
            "critique_needed",
            "look critique, a fresh subagent, notes critique (offered once; the render does not wait on it)",
            call("look", input),
        ));
    }
    if with_check {
        check_gate(svc, project_id, revision, doc, state, gathered, &mut gates)?;
    }
    let references_waived = whole
        .iter()
        .all(|scene| waived(doc, crate::references::REFERENCE_WAIVER, scene));
    let late = (!whole.is_empty() && !references_waived)
        .then(|| crate::references::built_before_references(state))
        .flatten();
    if let Some(waive) = late {
        gates.push(
            gate(
                "reference_needed",
                "waive_check reference (references saved after the build)",
                Some(waive),
            )
            .named("references saved before the build (or a waiver)"),
        );
    } else if !whole.is_empty()
        && !references_waived
        && crate::references::saved_refs(state).saved.is_empty()
        && whole
            .iter()
            .any(|scene| scene.duration >= crate::references::REFERENCE_SKIP_UNDER)
    {
        let search = crate::order::reference_searches(state, &crate::order::song_title(state))
            .map_or_else(|| "<an edit like yours>".to_string(), |found| found.search);
        gates.push(
            gate(
                "reference_needed",
                format!(
                    "library inspire (save {}; the final render runs look versus)",
                    crate::references::REFERENCES_WANTED
                ),
                call("library", json!({ "topic": "inspire", "search": search })),
            )
            .named(format!(
                "{} saved reference edits",
                crate::references::REFERENCES_WANTED
            )),
        );
    }
    Ok(gates)
}

/// The check gate: the open findings that block a final render, from the full check this
/// revision kept, else the data rules.
fn check_gate(
    svc: &AgentService,
    project_id: &str,
    revision: u64,
    doc: &Document,
    state: &AgentState,
    gathered: Option<&crate::check_facts::CheckFacts>,
    gates: &mut Vec<Gate>,
) -> Result<(), crate::AgentError> {
    let whole = whole_scenes(doc);
    let real = crate::critique::real_edit(state, doc);
    let own;
    let facts = match gathered {
        Some(facts) => facts,
        None => {
            let mut fonts = FontRegistry::with_bundled();
            StageMedia::new(svc.media()).register_fonts(&mut fonts, doc);
            own = crate::check_facts::gather(svc, project_id, doc, state, Some(&fonts));
            &own
        }
    };
    let mut blocking = 0;
    let mut rules: Vec<String> = Vec::new();
    for scene in &whole {
        let report = match svc.cached_full_check(project_id, revision, &scene.id, None, facts) {
            Some(report) => report,
            None => svc.cached_data_check(project_id, revision, doc, scene, None, facts)?,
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
        gates.push(gate(
            "check_failed",
            format!(
                "check fix:\"auto\", then fix {} ({})",
                crate::viewer::plural(blocking, "finding"),
                rules.join(", ")
            ),
            call("check", json!({ "fix": "auto" })),
        ));
    }
    Ok(())
}

/// A gate's call in a few words (shortCall): the tool, then its action, mode, topic or first
/// op, then a checkpoint's id: "notes checkpoint rough", "library inspire".
fn short_call(call: &Value) -> String {
    let tool = call["tool"].as_str().unwrap_or("");
    let input = &call["input"];
    let mut parts = vec![tool.to_string()];
    let what = ["action", "mode", "topic"]
        .iter()
        .find_map(|key| input[*key].as_str().map(str::to_string))
        .or_else(|| input["ops"][0]["op"].as_str().map(str::to_string))
        // A call kept as its text (a need's): its action from the text.
        .or_else(|| {
            let text = call["text"].as_str()?;
            let at = text.find("action:\"")? + "action:\"".len();
            text[at..].split('"').next().map(str::to_string)
        });
    parts.extend(what.filter(|word| !word.is_empty()));
    if input["action"] == "checkpoint"
        && let Some(id) = input["id"].as_str()
    {
        parts.push(id.to_string());
    }
    parts.retain(|part| !part.is_empty());
    parts.join(" ")
}

/// The check's counts line extra (finalNeedsNote): every open gate but the check (its findings
/// are counted) and the critic round (offered once), each by name with the tool that clears it:
/// "a final render also needs: stop board (notes checkpoint board), 3 saved reference edits
/// (library inspire)", or "" when nothing is missing.
pub(crate) fn final_needs_note(
    svc: &AgentService,
    project_id: &str,
    revision: u64,
    doc: &Document,
    (state, settings): (&AgentState, &DashboardSettings),
) -> String {
    let Ok(gates) = gates_of(
        svc,
        project_id,
        revision,
        doc,
        (state, settings),
        None,
        false,
    ) else {
        return String::new();
    };
    let items: Vec<String> = gates
        .iter()
        .filter(|gate| !matches!(gate.code, "check_failed" | "critique_needed"))
        .map(|gate| {
            let name = gate.named.as_deref().unwrap_or(&gate.words);
            match &gate.call {
                Some(call) => format!("{name} ({})", short_call(call)),
                None => name.to_string(),
            }
        })
        .collect();
    if items.is_empty() {
        return String::new();
    }
    let more = if items.len() > 4 {
        format!(", +{}", items.len() - 4)
    } else {
        String::new()
    };
    format!(
        "a final render also needs: {}{more}",
        items[..items.len().min(4)].join(", ")
    )
}

/// A gate's call as the agent types it: `notes {"action":"answer",...}`.
fn call_text(call: &Value) -> String {
    match call["text"].as_str() {
        Some(text) => text.to_string(),
        None => crate::brief_save::call_text(call),
    }
}

/// The gates as one line after `lead`: "to final: 1) notes needs (M1) 2) render final"; with
/// `calls`, each step with its ready call, in the order to send them (the render refusal).
pub(crate) fn to_final_line_with(gates: &[Gate], lead: &str, calls: bool) -> String {
    let steps: Vec<String> = gates
        .iter()
        .map(|gate| match (&gate.call, calls) {
            (Some(call), true) => format!("{}: {}", gate.words, call_text(call)),
            _ => gate.words.clone(),
        })
        .chain(["render final".to_string()])
        .enumerate()
        .map(|(index, words)| format!("{}) {words}", index + 1))
        .collect();
    format!("{lead} {}", steps.join(" "))
}

/// The gates as one line: "to final: 1) notes needs (M1) 2) render final".
pub(crate) fn to_final_line(gates: &[Gate]) -> String {
    to_final_line_with(gates, "to final:", false)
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
    final_gates(
        svc,
        project_id,
        project.revision,
        doc,
        state,
        settings,
        None,
    )
    .map(|gates| to_final_line(&gates))
    .unwrap_or_default()
}

/// status's "to final:" line (service-check.mjs status): past the build (it has layers, it was
/// checked once, no stop waits and the storyboard stop is not open), every gate left; else None.
/// It reads the check facts status already gathered.
pub(crate) fn status_to_final_line(
    svc: &AgentService,
    project_id: &str,
    revision: u64,
    doc: &Document,
    (state, settings): (&AgentState, &DashboardSettings),
    facts: &crate::check_facts::CheckFacts,
) -> Option<String> {
    let prebuild = state.stops.iter().any(|round| round["status"] == "waiting")
        || crate::order::open_stops(state, settings, doc)
            .iter()
            .any(|(kind, _)| *kind == "board");
    if !has_layers(doc) || state.checked.is_none() || prebuild {
        return None;
    }
    final_gates(svc, project_id, revision, doc, state, settings, Some(facts))
        .ok()
        .map(|gates| to_final_line(&gates))
}

/// A final render's refusal with every gate still open named after its own words
/// (withOpenGates): its code and next call stay. The refusing gate is listed even when only the
/// render's own check found it. The person's own render (the app) and an approved one list none;
/// a still waits only for the stops and the check. Other answers pass through unchanged.
#[allow(clippy::too_many_arguments)]
pub(crate) fn with_open_gates(
    svc: &AgentService,
    project_id: &str,
    revision: u64,
    doc: &Document,
    state: &AgentState,
    settings: &DashboardSettings,
    caller: &crate::CallerContext,
    still: bool,
    mut refused: crate::ToolResponse,
) -> crate::ToolResponse {
    if caller.channel == "desktop" || caller.approved.is_some() {
        return refused;
    }
    let Some(code) = refused.error_code.clone().filter(|_| !refused.ok) else {
        return refused;
    };
    let Ok(mut gates) = final_gates(svc, project_id, revision, doc, state, settings, None) else {
        return refused;
    };
    if still {
        gates.retain(|gate| matches!(gate.code, "stops_open" | "check_failed"));
    }
    let family = |code: &str| {
        ["_needed", "_open", "_unchecked", "_failed"]
            .iter()
            .find_map(|end| code.strip_suffix(end))
            .unwrap_or(code)
            .to_string()
    };
    if !gates.iter().any(|gate| family(gate.code) == family(&code)) {
        let words = if code == "check_failed" {
            "check fix:\"auto\", then fix the findings named here".to_string()
        } else {
            format!("clear {code}")
        };
        gates.insert(0, gate("refused", words, None));
    }
    let message = format!(
        "{} {}.",
        refused.text,
        to_final_line_with(&gates, "A final render still needs:", true)
    );
    if refused.data["reason"].is_string() {
        refused.data["reason"] = json!(message);
    }
    refused.text = message;
    refused
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_refusal_line_names_each_step_with_its_call() {
        let gates = vec![
            gate(
                "stops_open",
                "notes checkpoint rough",
                call("notes", json!({ "action": "checkpoint", "id": "rough" })),
            ),
            gate("refused", "clear needs_open", None),
        ];
        assert_eq!(
            to_final_line_with(&gates, "A final render still needs:", true),
            "A final render still needs: 1) notes checkpoint rough: notes {\"action\":\"checkpoint\",\"id\":\"rough\"} 2) clear needs_open 3) render final"
        );
        assert_eq!(
            to_final_line(&gates),
            "to final: 1) notes checkpoint rough 2) clear needs_open 3) render final"
        );
    }
}
