//! Final-render readiness gates, ordered to redo the least work: a waiting stop, the
//! direction lock, the needs, the stops the settings still ask, the critic round offered once, the
//! check's open findings and the saved references. Each gate has the call that clears it. The
//! direction lock and the critic round are advice: listed, but no final render is refused for
//! them, and their words say so.
//!
//! The gates show as one line in three places: after the last stop passes on a built video
//! (finalGatesLine), in status once the video is built and checked ("to final: 1) ... N) render
//! final"), and after a final render's refusal ("A final render still needs: 1) words: call ...").
//!
//! References saved after the first build (`firstBuild`, kept by the edit that built first) ask
//! for the waiver. The check gate's call sends the first blocking error's own ops as an edit, else
//! check {fix:"auto"}. The style bible's font gap (bibleFontGap) shows in the check's counts line
//! and after the refusal, which ends with the waived count (waivedNote).

use kino_quality::{CheckReport, Finding, FixSpec, blocks_final};
use kino_schema::{CheckWaiver, DashboardSettings, Document, Layer, LayerType, Scene};
use kino_store::{AgentCodes, AgentState};
use kino_text::FontRegistry;
use serde_json::{Value, json};

use crate::AgentService;
use crate::refs::ref_name;
use crate::stage_media::StageMedia;

/// One open gate: its code, the words of the step, the call that clears it, and what the check's
/// counts line calls it (`named`, the original's gate.named; else its words). `advice`: the render
/// does not wait on it.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Gate {
    pub code: &'static str,
    pub words: String,
    pub call: Option<Value>,
    pub named: Option<String>,
    pub advice: bool,
}

/// What a final render still waits for, and what is worth doing before it that it does not wait on.
#[derive(Debug, Default)]
pub(crate) struct FinalNote {
    pub needs: String,
    pub advice: String,
}

fn gate(code: &'static str, words: impl Into<String>, call: Option<Value>) -> Gate {
    Gate {
        code,
        words: words.into(),
        call,
        named: None,
        advice: false,
    }
}

impl Gate {
    fn named(mut self, named: impl Into<String>) -> Self {
        self.named = Some(named.into());
        self
    }

    /// Nothing refuses a final render for this one: its words must say so.
    fn advice(mut self) -> Self {
        self.advice = true;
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

pub(crate) fn waived(doc: &Document, code: &str, scene: &Scene) -> bool {
    doc.check_waivers
        .iter()
        .flatten()
        .any(|waiver| waiver.code == code && (waiver.target == "*" || waiver.target == scene.id))
}

/// The findings of a check that hold a final render: the render refuses by them
/// (`check::final_render_blockers`) and the list counts them. Any open error, and in a real edit
/// (a brief, and more layers than a rough pass) the technical warnings; those never hold a still.
pub(crate) fn check_blockers<'a>(
    report: &'a CheckReport,
    state: &AgentState,
    doc: &Document,
    still: bool,
) -> Vec<&'a Finding> {
    let real = !still && crate::critique::real_edit(state, doc);
    (report.findings.iter())
        .filter(|finding| blocks_final(finding, real))
        .collect()
}

/// Whose gates are listed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListFor {
    /// A final render of the whole video.
    Film,
    /// A final still: of these gates only the stops and the check hold it.
    Still,
    /// The check's own counts line: it names its findings itself, and reads no report again.
    CheckLine,
}

/// The final render's open gates, in the original's order. A gate the render does not refuse on
/// is marked as advice: each question here is the one the render asks. The check reads the full
/// check this revision kept, else the data rules (kept per revision too), read with the facts the
/// caller already gathered or, without them, facts gathered here with the project's fonts.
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
        ListFor::Film,
    )
}

fn gates_of(
    svc: &AgentService,
    project_id: &str,
    revision: u64,
    doc: &Document,
    (state, settings): (&AgentState, &DashboardSettings),
    gathered: Option<&crate::check_facts::CheckFacts>,
    list_for: ListFor,
) -> Result<Vec<Gate>, crate::AgentError> {
    let whole = whole_scenes(doc);
    let mut gates: Vec<Gate> = Vec::new();
    let waiting = crate::stops::waiting_stop(state);
    if let Some(stop) = &waiting {
        let id = &stop.id;
        gates.push(
            gate(
                "stops_open",
                format!("{id} waits for the person in kino"),
                call("notes", json!({ "action": "wait", "id": id })),
            )
            .named(format!("the person's answer to {id} in kino")),
        );
    }
    let layers = doc.scenes.iter().map(|scene| scene.layers.len()).sum();
    let house = if layers > crate::direction_lock::ROUGH_LAYERS
        && crate::brief_save::has_brief(state.brief.as_ref())
    {
        svc.house().others(project_id, Some(&doc.name))
    } else {
        Vec::new()
    };
    if let Some((_, lock)) =
        crate::direction_lock::lock_needed_with_house(state, Some(doc), layers, &house)
    {
        let left = crate::direction_lock::lock_left(state, Some(doc));
        gates.push(
            gate(
                "direction_needed",
                "notes brief (lock the direction; the render does not wait on it)",
                Some(lock),
            )
            .named(format!("style bible: {}", left.join(", ")))
            .advice(),
        );
    }
    // The same question the render asks of the scene it draws (needs_gate), for each of them.
    let wait = whole.iter().find_map(|scene| {
        crate::needs::needs_wait(state, doc, scene, || {
            crate::needs::has_speech(svc, doc, state.brief.as_ref(), scene)
        })
    });
    match wait {
        Some(crate::needs::NeedsWait::Open(open)) => {
            let ids: Vec<&str> = open
                .iter()
                .map(|need| need["id"].as_str().unwrap_or(""))
                .collect();
            // The need's next call is written as text with placeholders: kept as that text.
            let next = crate::needs::need_next_call(&open[0]);
            gates.push(
                gate(
                    "needs_open",
                    format!("notes needs ({})", ids.join(" ")),
                    Some(json!({ "tool": "notes", "text": next })),
                )
                .named(format!("needs answered ({})", ids.join(" "))),
            );
        }
        Some(crate::needs::NeedsWait::Unchecked) => {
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
        None => {}
    }
    let waiting_kind = waiting.as_ref().map(|stop| stop.kind.as_str());
    let open: Vec<(&str, Option<&Value>)> = crate::nobody::stops_that_hold(state, settings, doc)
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
        gates.push(
            gate(
                "critique_needed",
                "look critique, a fresh subagent, notes critique (offered once; the render does not wait on it)",
                call("look", input),
            )
            .advice(),
        );
    }
    if list_for != ListFor::CheckLine {
        let still = list_for == ListFor::Still;
        let on = (project_id, revision, doc);
        gates.extend(check_gate(svc, on, state, gathered, still)?);
    }
    let wait =
        (whole.iter()).find_map(|scene| crate::references::reference_wait(state, doc, scene));
    match wait {
        Some(crate::references::ReferenceWait::BuiltBefore(waive)) => gates.push(
            gate(
                "reference_needed",
                "waive_check reference (built before any reference was saved; one saved now does not count)",
                Some(waive),
            )
            .named("a reference waiver (built before any reference was saved; one saved now does not count)"),
        ),
        Some(crate::references::ReferenceWait::NoneSaved) => {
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
        None => {}
    }
    if list_for == ListFor::Still {
        gates.retain(|gate| matches!(gate.code, "stops_open" | "check_failed"));
    }
    // In auto mode the order of work is advice; the render's receipt says what was left out.
    if settings.is_auto() {
        let advice = ["needs_open", "needs_unchecked", "reference_needed"];
        gates.retain(|gate| !advice.contains(&gate.code));
    }
    Ok(gates)
}

/// The check gate: the open findings that block a final render, from the full check this
/// revision kept, else the data rules.
fn check_gate(
    svc: &AgentService,
    (project_id, revision, doc): (&str, u64, &Document),
    state: &AgentState,
    gathered: Option<&crate::check_facts::CheckFacts>,
    still: bool,
) -> Result<Option<Gate>, crate::AgentError> {
    let whole = whole_scenes(doc);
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
    let codes = crate::refs::assign_codes(&state.codes, doc, &Default::default());
    let real = !still && crate::critique::real_edit(state, doc);
    let mut blocking = 0;
    let mut rules: Vec<String> = Vec::new();
    let mut fixable: Option<Vec<Value>> = None;
    for scene in &whole {
        let report = match svc.cached_full_check(project_id, revision, doc, &scene.id, None, facts)
        {
            Some(report) => report,
            None => svc.cached_data_check(project_id, revision, doc, scene, None, facts)?,
        };
        let found = check_blockers(&report, state, doc, still);
        // What had its try goes out with the final, so it is no step left.
        let nobody = crate::final_tries::Anyway {
            approved: None,
            own: false,
        };
        let at = (scene.id.as_str(), revision);
        let found = found.into_iter().cloned().collect();
        let judged = crate::final_tries::judge(state, &nobody, at, found, real);
        blocking += judged.stops.len();
        for finding in &judged.stops {
            if !rules.contains(&finding.rule) {
                rules.push(finding.rule.clone());
            }
        }
        if fixable.is_none() {
            let mut open = report;
            open.findings = judged.stops;
            fixable = crate::check::first_fixable_error(&open, &codes);
        }
    }
    if blocking == 0 {
        return Ok(None);
    }
    rules.truncate(3);
    // A blocking error with ops as its fix: those ops as the call, else check fix:"auto".
    let next = match fixable {
        Some(ops) => call("edit", json!({ "ops": ops })),
        None => call("check", json!({ "fix": "auto" })),
    };
    let words = format!(
        "check fix:\"auto\", then fix {} ({})",
        crate::viewer::plural(blocking, "finding"),
        rules.join(", ")
    );
    Ok(Some(gate("check_failed", words, next)))
}

/// Formats waived rules (e.g. "49 waived (narrow_window 24, crop_no_subject 17, held_static all)"):
/// top 3 rules by count then name; a rule waived on
/// "*" says "all". "" when none.
pub(crate) fn waived_line<'a>(waivers: impl IntoIterator<Item = &'a CheckWaiver>) -> String {
    let mut by_rule: Vec<(&str, usize, bool)> = Vec::new();
    for waiver in waivers.into_iter().filter(|w| !w.code.is_empty()) {
        match by_rule.iter_mut().find(|(code, _, _)| *code == waiver.code) {
            Some(entry) => {
                entry.1 += 1;
                entry.2 |= waiver.target == "*";
            }
            None => by_rule.push((&waiver.code, 1, waiver.target == "*")),
        }
    }
    if by_rule.is_empty() {
        return String::new();
    }
    let total: usize = by_rule.iter().map(|(_, count, _)| count).sum();
    by_rule.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(b.0)));
    let top: Vec<String> = by_rule
        .iter()
        .take(3)
        .map(|(code, count, all)| {
            if *all {
                format!("{code} all")
            } else {
                format!("{code} {count}")
            }
        })
        .collect();
    format!("{total} waived ({})", top.join(", "))
}

/// The project's waivers that still silence a finding (waiversInUse): every waiver but those no
/// rule used in any whole scene, from the reports this revision kept, else the data rules.
pub(crate) fn waivers_in_use(
    svc: &AgentService,
    project_id: &str,
    revision: u64,
    doc: &Document,
    facts: &crate::check_facts::CheckFacts,
) -> Vec<CheckWaiver> {
    if doc.check_waivers.as_ref().is_none_or(Vec::is_empty) {
        return Vec::new();
    }
    let reports: Vec<kino_quality::CheckReport> = whole_scenes(doc)
        .into_iter()
        .filter_map(|scene| {
            svc.cached_full_check(project_id, revision, doc, &scene.id, None, facts)
                .or_else(|| {
                    svc.cached_data_check(project_id, revision, doc, scene, None, facts)
                        .ok()
                })
        })
        .collect();
    let stale = crate::check::stale_everywhere(&reports);
    doc.check_waivers
        .iter()
        .flatten()
        .filter(|waiver| {
            !stale
                .iter()
                .any(|gone| crate::check::same_waiver(gone, waiver))
        })
        .cloned()
        .collect()
}

/// " 39 waived (crop_no_subject 17, held_static 9).": how many findings the agent called fine, at
/// the last step (the final gate's refusal and the final render's receipt), or "" (waivedNote).
pub(crate) fn waived_note_for(
    svc: &AgentService,
    project_id: &str,
    revision: u64,
    doc: &Document,
    state: &AgentState,
) -> String {
    waived_note(&live_waivers(svc, project_id, revision, doc, state))
}

/// waivers_in_use with the check facts gathered here; no work when the project waives nothing.
pub(crate) fn live_waivers(
    svc: &AgentService,
    project_id: &str,
    revision: u64,
    doc: &Document,
    state: &AgentState,
) -> Vec<CheckWaiver> {
    if doc.check_waivers.as_ref().is_none_or(Vec::is_empty) {
        return Vec::new();
    }
    let mut fonts = FontRegistry::with_bundled();
    StageMedia::new(svc.media()).register_fonts(&mut fonts, doc);
    let facts = crate::check_facts::gather(svc, project_id, doc, state, Some(&fonts));
    waivers_in_use(svc, project_id, revision, doc, &facts)
}

/// The waived note of `waivers` (waivedNote over waivers already in use).
pub(crate) fn waived_note(waivers: &[CheckWaiver]) -> String {
    let line = waived_line(waivers);
    if line.is_empty() {
        line
    } else {
        format!(" {line}.")
    }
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

/// Where the style bible's fonts and the faces on screen differ (bibleFontGap): what differs, the
/// call that writes the screen's faces into the bible and the call that sets the layers back.
pub(crate) struct BibleFontGap {
    pub words: String,
    pub update: Value,
    pub back: Value,
}

/// The style bible's fonts against the faces on screen (bibleFontGap): the role_font_drift
/// findings that hold layers to the bible's face. A director who changed faces after the bible was
/// written (set_font) gets which layers differ, the one call that writes what is on screen into
/// the bible, and the one call that sets the layers back. The layers of the same role, in the same
/// face and within a quarter of a named layer's size go back with them, each beside a named layer
/// of its weight (else its own weight: set_font takes the nearest). `None` when none differ.
pub(crate) fn bible_font_gap(
    findings: &[&Finding],
    doc: &Document,
    codes: &AgentCodes,
    state: &AgentState,
) -> Option<BibleFontGap> {
    let style = state.brief.as_ref()?.get("style")?;
    let bible = style.get("fonts")?.as_object()?;
    if bible.is_empty() {
        return None;
    }
    let layers: Vec<&Layer> = doc.scenes.iter().flat_map(|s| s.layers.iter()).collect();
    let layer_of = |id: &str| layers.iter().copied().find(|layer| layer.id == id);
    let name = |id: &str| ref_name(id, codes);
    let mut fonts = serde_json::Map::new();
    let mut parts: Vec<String> = Vec::new();
    let mut ops: Vec<Value> = Vec::new();
    for finding in findings {
        if finding.rule != "role_font_drift"
            || finding.waived
            || !finding
                .required
                .as_deref()
                .is_some_and(|r| r.starts_with("the style bible's"))
        {
            continue;
        }
        let Some(FixSpec::Font {
            item_ids,
            family: bible_family,
            ..
        }) = &finding.fix
        else {
            continue;
        };
        let measured = finding.measured.as_deref().unwrap_or("");
        let role = measured.split(" in ").next().unwrap_or("");
        let role = role.split(" (voice").next().unwrap_or(role);
        let key = if role == "speech" {
            if bible.contains_key("quote") {
                "quote"
            } else {
                "caption"
            }
        } else {
            role
        };
        let mut ids: Vec<String> = Vec::new();
        for id in item_ids {
            if layer_of(id).is_some() && !ids.contains(id) {
                ids.push(id.clone());
            }
        }
        // The face most of the named layers are in now.
        let mut counts: Vec<(&str, usize)> = Vec::new();
        for id in &ids {
            let family = layer_of(id).map_or("", |layer| layer.font_family.as_str());
            if family.is_empty() {
                continue;
            }
            match counts.iter_mut().find(|(f, _)| *f == family) {
                Some(entry) => entry.1 += 1,
                None => counts.push((family, 1)),
            }
        }
        let screen = counts
            .iter()
            .fold(None::<(&str, usize)>, |best, &(family, n)| match best {
                Some((_, most)) if most >= n => best,
                _ => Some((family, n)),
            })
            .map(|(family, _)| family.to_string());
        let Some(screen) = screen else { continue };
        if fonts.contains_key(key) {
            continue;
        }
        fonts.insert(key.to_string(), json!({ "family": screen }));
        let same = |a: &str, b: &str| a.trim().eq_ignore_ascii_case(b.trim());
        let named: Vec<&Layer> = ids.iter().filter_map(|id| layer_of(id)).collect();
        let alike = |layer: &Layer| {
            named.iter().any(|other| {
                other.role.is_some()
                    && other.role == layer.role
                    && (layer.font_size - other.font_size).abs() <= 0.25 * other.font_size
            })
        };
        // The named layers back in the bible's face, one call per weight.
        let mut back: Vec<(f64, Vec<String>)> = Vec::new();
        for layer in &named {
            match back.iter_mut().find(|(w, _)| *w == layer.font_weight) {
                Some(entry) => entry.1.push(layer.id.clone()),
                None => back.push((layer.font_weight, vec![layer.id.clone()])),
            }
        }
        for layer in &layers {
            if ids.contains(&layer.id)
                || layer.layer_type != LayerType::Text
                || !alike(layer)
                || !same(&layer.font_family, &screen)
            {
                continue;
            }
            match back.iter_mut().find(|(w, _)| *w == layer.font_weight) {
                Some(entry) => entry.1.push(layer.id.clone()),
                None => back.push((layer.font_weight, vec![layer.id.clone()])),
            }
            ids.push(layer.id.clone());
        }
        ops.extend(back.iter().map(|(weight, ids)| {
            let mut op = json!({
                "op": "set_font",
                "layerIds": ids.iter().map(|id| name(id)).collect::<Vec<_>>(),
                "family": bible_family,
            });
            if *weight > 0.0 {
                op["weight"] = if weight.fract() == 0.0 {
                    json!(*weight as i64)
                } else {
                    json!(weight)
                };
            }
            op
        }));
        let shown: Vec<String> = ids.iter().take(3).map(|id| name(id)).collect();
        let more = if ids.len() > 3 {
            format!(" +{}", ids.len() - 3)
        } else {
            String::new()
        };
        parts.push(format!(
            "{key} {}{more} in {screen} (bible {bible_family})",
            shown.join(" ")
        ));
    }
    if parts.is_empty() {
        return None;
    }
    let mut style = json!({ "fonts": fonts });
    if style_by_you(state) {
        style["by"] = json!("you");
        style["quote"] = json!("<their words approving it>");
    } else {
        style["by"] = json!("guessed");
    }
    Some(BibleFontGap {
        words: parts.join("; "),
        update: json!({ "tool": "notes", "input": { "action": "brief", "fields": { "style": style } } }),
        back: json!({ "tool": "edit", "input": { "ops": ops } }),
    })
}

fn style_by_you(state: &AgentState) -> bool {
    state
        .brief
        .as_ref()
        .and_then(|brief| brief.get("style"))
        .and_then(|style| style.get("by"))
        .and_then(Value::as_str)
        == Some("you")
}

/// The check's counts line extra (finalNeedsNote): every open gate but the check (its findings
/// are counted) and the critic round (offered once), each by name with the tool that clears it:
/// "a final render also needs: stop board (notes checkpoint board), 3 saved reference edits
/// (library inspire)", or "" when nothing is missing. The direction lock, and where the style
/// bible's fonts differ from the screen (`findings`, the check's own), are its advice.
pub(crate) fn final_needs_note(
    svc: &AgentService,
    project_id: &str,
    revision: u64,
    doc: &Document,
    (state, settings): (&AgentState, &DashboardSettings),
    (findings, codes): (&[&Finding], &AgentCodes),
) -> FinalNote {
    let Ok(gates) = gates_of(
        svc,
        project_id,
        revision,
        doc,
        (state, settings),
        None,
        ListFor::CheckLine,
    ) else {
        return FinalNote::default();
    };
    let (mut needs, mut advice) = (Vec::new(), Vec::new());
    for gate in gates.iter().filter(|gate| gate.code != "critique_needed") {
        let name = gate.named.as_deref().unwrap_or(&gate.words);
        let item = match &gate.call {
            Some(call) => format!("{name} ({})", short_call(call)),
            None => name.to_string(),
        };
        if gate.advice {
            advice.push(item);
        } else {
            needs.push(item);
        }
    }
    if let Some(gap) = bible_font_gap(findings, doc, codes, state) {
        advice.push(format!(
            "style fonts differ on screen: {} (update the bible: notes brief; or set the layers back: edit set_font)",
            gap.words
        ));
    }
    let line = |lead: &str, items: Vec<String>| {
        if items.is_empty() {
            return String::new();
        }
        let more = if items.len() > 4 {
            format!(", +{}", items.len() - 4)
        } else {
            String::new()
        };
        format!("{lead}: {}{more}", items[..items.len().min(4)].join(", "))
    };
    FinalNote {
        needs: line("a final render also needs", needs),
        advice: line(
            "worth doing before a final render, which does not wait on it",
            advice,
        ),
    }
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
    let words = |gate: &Gate| match (&gate.call, calls) {
        (Some(call), true) => format!("{}: {}", gate.words, call_text(call)),
        _ => gate.words.clone(),
    };
    let (advice, needs): (Vec<&Gate>, Vec<&Gate>) = gates.iter().partition(|gate| gate.advice);
    let steps: Vec<String> = (needs.into_iter().map(words))
        .chain(["render final".to_string()])
        .enumerate()
        .map(|(index, words)| format!("{}) {words}", index + 1))
        .collect();
    let advice: String = (advice.into_iter())
        .map(|gate| format!(" Also worth doing: {}.", words(gate)))
        .collect();
    format!("{lead} {}{advice}", steps.join(" "))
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
    // The person's own render lists no gates; one they approved lists none but still sees what
    // is waived.
    if caller.channel == "desktop" {
        return refused;
    }
    let Some(code) = refused.error_code.clone().filter(|_| !refused.ok) else {
        return refused;
    };
    if caller.person_approved() {
        let waived = waived_note_for(svc, project_id, revision, doc, state);
        refused.text.push_str(&waived);
        if let Some(reason) = refused.data["reason"].as_str() {
            refused.data["reason"] = json!(format!("{reason}{waived}"));
        }
        return refused;
    }
    let mut fonts = FontRegistry::with_bundled();
    StageMedia::new(svc.media()).register_fonts(&mut fonts, doc);
    let facts = crate::check_facts::gather(svc, project_id, doc, state, Some(&fonts));
    let waived = waived_note(&waivers_in_use(svc, project_id, revision, doc, &facts));
    let list_for = if still { ListFor::Still } else { ListFor::Film };
    let Ok(mut gates) = gates_of(
        svc,
        project_id,
        revision,
        doc,
        (state, settings),
        Some(&facts),
        list_for,
    ) else {
        return refused;
    };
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
    // Where the style bible's fonts and the screen differ, from the reports this revision kept.
    let mut findings: Vec<Finding> = Vec::new();
    for scene in whole_scenes(doc) {
        let report = match svc.cached_full_check(project_id, revision, doc, &scene.id, None, &facts)
        {
            Some(report) => report,
            None => match svc.cached_data_check(project_id, revision, doc, scene, None, &facts) {
                Ok(report) => report,
                Err(_) => continue,
            },
        };
        findings.extend(report.findings.iter().cloned());
    }
    let findings: Vec<&Finding> = findings.iter().collect();
    let codes = crate::refs::assign_codes(&state.codes, doc, &Default::default());
    let fonts = bible_font_gap(&findings, doc, &codes, state)
        .map(|gap| {
            format!(
                " The style bible's fonts differ from the screen ({}); update the bible to the screen: {} or set the layers back: {}.",
                gap.words,
                call_text(&gap.update),
                call_text(&gap.back)
            )
        })
        .unwrap_or_default();
    let message = format!(
        "{} {}.{fonts}{waived}",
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
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// A service on its own data folder with one project saved, and that folder.
    async fn project_of(doc: Document, brief: Value) -> (AgentService, std::path::PathBuf, String) {
        let dir = std::env::temp_dir().join(format!("kino-final-gates-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(crate::ServiceConfig::new(&dir)).expect("open");
        let saved = svc.store().create_project(doc, None).await.expect("create");
        let pid = saved.document.id.clone();
        svc.agent_state()
            .update(&pid, |state| state.brief = Some(brief))
            .await
            .expect("brief");
        (svc, dir, pid)
    }

    fn waiver(code: &str, target: &str) -> CheckWaiver {
        CheckWaiver {
            code: code.into(),
            target: target.into(),
            reason: "fine".into(),
            detail: None,
            extra: Default::default(),
        }
    }

    #[tokio::test]
    async fn a_missing_direction_is_advice_and_never_called_a_need_of_the_final_render() {
        // Past a rough first pass with no style bible; too short for any stop or reference.
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 4.0;
        doc.scenes[0].layers = (0..=crate::direction_lock::ROUGH_LAYERS)
            .map(|_| kino_schema::create_layer(LayerType::Rectangle))
            .collect();
        let (svc, dir, pid) = project_of(doc, json!({ "rev": 1, "goal": "a teaser" })).await;
        let caller = crate::CallerContext::for_channel("mcp");
        let input = json!({ "project": pid, "pixels": false });
        let checked = svc
            .call(crate::ToolVerb::Check, input, caller)
            .await
            .expect("check");
        let counts = checked.text.lines().next().unwrap_or_default();
        assert!(counts.contains("style bible: "), "{counts}");
        assert!(!counts.contains("a final render also needs"), "{counts}");
        assert_eq!(checked.data["finalGatesBlocked"], json!(false), "{counts}");
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_waiver_on_one_scene_leaves_the_gates_of_the_others() {
        // The render asks each scene by itself, so the list must too.
        let mut doc = kino_schema::create_document();
        let mut other = doc.scenes[0].clone();
        other.id = "s-other".to_string();
        other.name = "Other".to_string();
        doc.scenes.push(other);
        doc.check_waivers = Some(vec![waiver(crate::needs::NEEDS_WAIVER, &doc.scenes[0].id)]);
        let (svc, dir, pid) = project_of(doc.clone(), json!({ "goal": "a teaser" })).await;
        let need = json!({ "what": "a logo", "ask": "Do you have it?" });
        let state = svc
            .agent_state()
            .update(&pid, |state| {
                crate::needs::add_needs(state, vec![need], 1, "now").expect("need");
                state.clone()
            })
            .await
            .expect("needs");
        let caller = crate::CallerContext::for_channel("mcp");
        let refused = |doc: &Document, at: usize| {
            crate::needs::needs_gate(&state, &caller, doc, &doc.scenes[at], false, None, || false)
                .is_some()
        };
        let settings = svc.dashboard_state().settings();
        let listed = |doc: &Document| {
            final_gates(&svc, &pid, 1, doc, &state, &settings, None)
                .expect("gates")
                .iter()
                .any(|gate| gate.code == "needs_open")
        };
        assert!(!refused(&doc, 0) && refused(&doc, 1));
        assert!(listed(&doc), "the other scene still waits");
        doc.check_waivers = Some(vec![waiver(crate::needs::NEEDS_WAIVER, "*")]);
        assert!(!refused(&doc, 1) && !listed(&doc));

        // The references gate too: a waived long scene and a short one ask for none.
        (doc.scenes[0].duration, doc.scenes[1].duration) = (10.0, 3.0);
        let asks_references = |doc: &Document| {
            gates_of(
                &svc,
                &pid,
                1,
                doc,
                (&state, &settings),
                None,
                ListFor::CheckLine,
            )
            .expect("gates")
            .iter()
            .any(|gate| gate.code == "reference_needed")
        };
        assert!(asks_references(&doc));
        let first = doc.scenes[0].id.clone();
        doc.check_waivers = Some(vec![waiver(crate::references::REFERENCE_WAIVER, &first)]);
        assert!(!asks_references(&doc));
        let refused = |at: usize| {
            let scene = &doc.scenes[at];
            crate::references::reference_refusal(&state, &caller, &doc, scene, false, None)
        };
        assert!(refused(0).is_none() && refused(1).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_waiting_stop_is_listed_exactly_when_the_render_refuses_on_it() {
        // Too short for the stops a briefed video meets by itself.
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 4.0;
        let (svc, dir, pid) = project_of(doc.clone(), json!({ "goal": "a teaser" })).await;
        let settings = svc.dashboard_state().settings();
        let caller = crate::CallerContext::for_channel("mcp");
        // What a final render asks of the stops: the write gate, then the order of the stops.
        let refused = |state: &AgentState| {
            crate::stops::check_write_gate(state, &Default::default(), &caller).is_err()
                || crate::order::refuse_final_while_stops_open(state, &settings, &caller, &doc)
                    .is_some()
        };
        let listed = |state: &AgentState| {
            gates_of(
                &svc,
                &pid,
                1,
                &doc,
                (state, &settings),
                None,
                ListFor::CheckLine,
            )
            .expect("gates")
            .iter()
            .any(|gate| gate.code == "stops_open")
        };
        let mut state = svc.agent_state().read(&pid).await.expect("state");
        assert!(!refused(&state) && !listed(&state));
        // The critic's question is asked in the chat, and the work goes on meanwhile.
        state.stops = vec![json!({ "id": "C1", "kind": "critique", "status": "waiting",
            "question": "keep them?", "askedAt": "", "rev": 1 })];
        assert!(!refused(&state) && !listed(&state));
        crate::stops::ask_stop(&mut state, crate::stops::StopKind::Rough, "ok?", 1, None);
        assert!(refused(&state) && listed(&state));
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn stops_the_render_passes_with_nobody_there_are_not_listed() {
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 20.0;
        let (svc, dir, pid) = project_of(doc.clone(), json!({ "rev": 1, "goal": "a film" })).await;
        let caller = crate::CallerContext::for_channel("mcp");
        // A person may answer; nobody can, but the storyboard is still open; nobody can, and only
        // rough, color and sound are open.
        for (nobody, skip_board_under, waits) in
            [(false, 60, true), (true, 0, true), (true, 60, false)]
        {
            let mut settings = svc.dashboard_state().settings();
            settings.limits.skip_board_under = skip_board_under;
            let state = (svc.agent_state())
                .update(&pid, |state| {
                    if nobody {
                        crate::nobody::remember(state, "nobody can answer during this run", "C1");
                    }
                    state.clone()
                })
                .await
                .expect("state");
            let on = (&state, &settings);
            let listed = gates_of(&svc, &pid, 1, &doc, on, None, ListFor::CheckLine)
                .expect("gates")
                .iter()
                .any(|gate| gate.code == "stops_open");
            // What a final render does, in its order: pass what it may, then refuse on the rest.
            crate::nobody::pass_open_stops(&svc, &pid, &settings, (1, &doc), &caller)
                .await
                .expect("passed");
            let state = svc.agent_state().read(&pid).await.expect("state");
            let refused =
                crate::order::refuse_final_while_stops_open(&state, &settings, &caller, &doc);
            assert_eq!(refused.is_some(), waits, "{nobody} {skip_board_under}");
            assert_eq!(listed, waits, "{nobody} {skip_board_under}");
        }
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_still_lists_only_the_findings_that_hold_a_still() {
        // A real edit (a brief and many layers) whose check left one warning: a film waits on it.
        let mut doc = kino_schema::create_document();
        doc.scenes[0].layers = (0..40)
            .map(|_| kino_schema::create_layer(LayerType::Rectangle))
            .collect();
        let (svc, dir, pid) = project_of(doc.clone(), json!({ "goal": "a teaser" })).await;
        let state = svc.agent_state().read(&pid).await.expect("state");
        let mut fonts = FontRegistry::with_bundled();
        StageMedia::new(svc.media()).register_fonts(&mut fonts, &doc);
        let facts = crate::check_facts::gather(&svc, &pid, &doc, &state, Some(&fonts));
        let mut report = svc
            .cached_data_check(&pid, 1, &doc, &doc.scenes[0], None, &facts)
            .expect("data check");
        let warned = kino_quality::Severity::Warn;
        report.findings = vec![Finding::new("type_covered", warned, "covered")];
        svc.keep_full_check(&pid, 1, &doc, None, &facts, &report);
        for still in [false, true] {
            let gate = crate::check::FinalGate {
                still,
                only_known: true,
                ..Default::default()
            };
            let refused =
                crate::check::final_render_blockers(&svc, &pid, 1, &doc, &doc.scenes[0], &gate)
                    .await
                    .expect("gate");
            let caller = crate::CallerContext::for_channel("mcp");
            let settings = svc.dashboard_state().settings();
            let said = crate::ToolResponse::error("stops_open", "Not yet.");
            let listed =
                with_open_gates(&svc, &pid, 1, &doc, &state, &settings, &caller, still, said);
            assert_eq!(refused.is_some(), !still);
            assert_eq!(
                listed.text.contains("type_covered"),
                !still,
                "{}",
                listed.text
            );
        }
        let _ = std::fs::remove_dir_all(dir);
    }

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

    #[test]
    fn the_waived_line_counts_by_rule_and_says_all_for_a_whole_video_waiver() {
        let waivers = [
            waiver("held_static", "*"),
            waiver("crop_no_subject", "L1"),
            waiver("crop_no_subject", "L2"),
        ];
        assert_eq!(
            waived_note(&waivers),
            " 3 waived (crop_no_subject 2, held_static all)."
        );
        assert_eq!(waived_note(&[]), "");
    }

    #[test]
    fn the_bible_font_gap_names_the_layers_off_the_bible_and_both_calls() {
        let mut doc = kino_schema::create_document();
        let text = |id: &str, size: f64, weight: f64| {
            let mut layer = kino_schema::create_layer(LayerType::Text);
            layer.id = id.to_string();
            layer.name = id.to_string();
            layer.font_family = "Syne".to_string();
            layer.font_size = size;
            layer.font_weight = weight;
            layer.role = Some(kino_schema::LayerRole::Caption);
            layer
        };
        // Two named captions, a third of the same role, face and size goes back with them; a
        // much bigger one stays.
        doc.scenes[0].layers = vec![
            text("c1", 40.0, 400.0),
            text("c2", 40.0, 700.0),
            text("c3", 44.0, 400.0),
            text("big", 120.0, 400.0),
        ];
        let finding = Finding::new("role_font_drift", kino_quality::Severity::Warn, "drift")
            .with_measured(
                "caption (voice #ffffff) in Syne ×2",
                "the style bible's Inter for caption text",
            )
            .with_fix(FixSpec::Font {
                item_ids: vec!["c1".to_string(), "c2".to_string()],
                family: "Inter".to_string(),
                weight: None,
                style: None,
                nearest: true,
                auto: true,
                why: None,
            });
        let mut state = AgentState::default();
        let codes = AgentCodes::default();
        assert!(bible_font_gap(&[&finding], &doc, &codes, &state).is_none());
        state.brief = Some(json!({ "style": { "fonts": { "caption": { "family": "Inter" } } } }));
        let gap = bible_font_gap(&[&finding], &doc, &codes, &state).expect("gap");
        assert_eq!(gap.words, "caption c1 c2 c3 in Syne (bible Inter)");
        assert_eq!(
            gap.update,
            json!({ "tool": "notes", "input": { "action": "brief", "fields": { "style": { "fonts": { "caption": { "family": "Syne" } }, "by": "guessed" } } } })
        );
        assert_eq!(
            gap.back["input"]["ops"],
            json!([
                { "op": "set_font", "layerIds": ["c1", "c3"], "family": "Inter", "weight": 400 },
                { "op": "set_font", "layerIds": ["c2"], "family": "Inter", "weight": 700 },
            ])
        );
        // A waived finding is no gap.
        let mut waived = finding.clone();
        waived.waived = true;
        assert!(bible_font_gap(&[&waived], &doc, &codes, &state).is_none());
    }
}
