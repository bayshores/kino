//! Names a waiver's target the way a finding does: check prints a layer's name or code, and a
//! finding carries its ID, so `waive_check` and `unwaive_check` turn one into the other.

use std::collections::HashMap;

use kino_anim::BACKGROUND_OWNER_ID;
use kino_quality::check_view::CheckView;
use kino_quality::{CheckReport, Finding};
use kino_schema::{CheckWaiver, Document};
use kino_store::{AgentCodes, AgentState};
use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::check::AUDIO_CRAFT_RULES;
use crate::font_help::GLYPHS_RULE;
use crate::inspect_lists::glob;
use crate::refs::{RefKind, RefResolver, ref_name};

type Refused = (String, Vec<String>);

/// Resolves the op's `target` to IDs. Returns an op to run before it: it drops the waivers an
/// older kino saved under the spelling the agent typed, which never matched a finding.
pub(crate) fn name_targets(
    doc: &Document,
    resolver: &RefResolver,
    op_type: &str,
    op: &mut Map<String, Value>,
) -> Result<Option<Value>, Refused> {
    // `targets` is the same field: one or many, whichever word it came under.
    if let Some(many) = op.remove("targets") {
        let mut all = match op.remove("target") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(list)) => list,
            Some(one) => vec![one],
        };
        match many {
            Value::Array(list) => all.extend(list),
            one => all.push(one),
        }
        op.insert("target".to_string(), Value::Array(all));
    }
    let typed: Vec<String> = match op.get("target") {
        Some(Value::String(one)) => vec![one.trim().to_string()],
        Some(Value::Array(many)) if many.iter().all(Value::is_string) => many
            .iter()
            .filter_map(Value::as_str)
            .map(|one| one.trim().to_string())
            .collect(),
        // Missing or not text: the op itself says what it needs.
        _ => return Ok(None),
    };
    let code = op.get("code").and_then(Value::as_str).unwrap_or_default();
    let saved = |target: &str| {
        doc.check_waivers
            .iter()
            .flatten()
            .any(|w| w.code == code && w.target == target)
    };
    let mut ids: Vec<String> = Vec::new();
    for target in &typed {
        match target_ids(resolver, target) {
            Ok(found) => ids.extend(found),
            // A waiver for something that is gone can still be dropped by the name it has.
            Err(_) if op_type == "unwaive_check" && saved(target) => {}
            Err(refused) => return Err(refused),
        }
    }
    let old: Vec<&String> = typed
        .iter()
        .filter(|target| !ids.contains(target) && saved(target))
        .collect();
    let drop_old =
        (!old.is_empty()).then(|| json!({ "type": "unwaive_check", "code": code, "target": old }));
    let mut unique: Vec<String> = Vec::new();
    for id in ids {
        if !unique.contains(&id) {
            unique.push(id);
        }
    }
    if unique.is_empty()
        && let Some(drop_old) = drop_old
    {
        op.insert("target".to_string(), drop_old["target"].clone());
        return Ok(None);
    }
    op.insert("target".to_string(), json!(unique));
    Ok(drop_old)
}

/// A layer deleted and made again under its name keeps its code (`RefResolver::declare_layer`),
/// and with it the waivers it had, unless it shows another file now. Says which ones moved.
pub(crate) fn carry_waivers(
    before: &Document,
    after: &mut Document,
    codes: &AgentCodes,
    reserved: &std::collections::BTreeMap<String, String>,
) -> Option<String> {
    let src = |doc: &Document, id: &str| {
        let mut layers = doc.scenes.iter().flat_map(|scene| &scene.layers);
        layers
            .find(|layer| layer.id == id)
            .map(|layer| layer.src.clone())
    };
    let mut kept = after.check_waivers.clone().unwrap_or_default();
    let mut moved: Vec<&str> = Vec::new();
    for waiver in before.check_waivers.iter().flatten() {
        let Some(code) = codes.by_id.get(&waiver.target) else {
            continue;
        };
        let Some((id, _)) = reserved.iter().find(|(_, promised)| *promised == code) else {
            continue;
        };
        let was = src(before, &waiver.target);
        let taken = (kept.iter())
            .any(|w| w.code == waiver.code && w.target == *id && w.detail == waiver.detail);
        if src(after, &waiver.target).is_some() || was.is_none() || src(after, id) != was || taken {
            continue;
        }
        let mut waiver = waiver.clone();
        waiver.target = id.clone();
        kept.push(waiver);
        if !moved.contains(&code.as_str()) {
            moved.push(code);
        }
    }
    if moved.is_empty() {
        return None;
    }
    after.check_waivers = Some(kept);
    let shown: Vec<&str> = moved.iter().take(MOST_TARGETS).copied().collect();
    Some(format!("waivers kept on rebuilt {}", shown.join(", ")))
}

/// The IDs one typed target stands for.
fn target_ids(resolver: &RefResolver, target: &str) -> Result<Vec<String>, Refused> {
    // A pattern of wildcards alone ("**", "?*") names everything, as "*" does.
    let everything = target.contains('*') && target.chars().all(|c| "*?.-_".contains(c));
    if everything || target.eq_ignore_ascii_case("all") {
        return Ok(vec!["*".to_string()]);
    }
    let problem = match resolver.resolve(target, RefKind::Layer) {
        Ok(id) => return Ok(vec![id]),
        Err(problem) => problem,
    };
    if let Ok(id) = resolver.resolve(target, RefKind::Scene) {
        return Ok(vec![id]);
    }
    // What check prints for a scene's background, and for a layer inside a component copy.
    if let Some(scene) = target.strip_suffix(".background")
        && resolver.resolve(scene, RefKind::Scene).is_ok()
    {
        return Ok(vec![BACKGROUND_OWNER_ID.to_string()]);
    }
    if target == BACKGROUND_OWNER_ID || target.contains('/') {
        return Ok(vec![target.to_string()]);
    }
    if !target.contains(['*', '?']) {
        return Err((problem.message, problem.suggestions));
    }
    // A pattern names what is there now: layers this edit made before it, and names with spaces.
    let named = glob(target);
    let scenes = (resolver.scenes().into_iter())
        .filter(|(id, name)| named(id) || named(name))
        .map(|(id, _)| id.to_string());
    let mut globbed = resolver.layers_named(&named);
    globbed.extend(scenes);
    if globbed.is_empty() {
        return Err((problem.message, problem.suggestions));
    }
    Ok(globbed)
}

/// The waivers a gate of its own reads, which are no check rule's code.
const GATE_WAIVERS: [&str; 8] = [
    "ask_unmet",
    "critique",
    "needs",
    "reference",
    "review",
    "spoiler",
    "treatments",
    "viewer",
];
/// Targets one line names.
const MOST_TARGETS: usize = 8;

/// A line for each target a waive_check of this edit names where no finding has its code: the
/// waiver is saved and waives nothing, so it says where that code is now. A rule only a full
/// check runs is judged by the last one kept, and not at all without one.
pub(crate) fn idle_waivers(
    svc: &AgentService,
    (project_id, revision): (&str, u64),
    doc: &Document,
    state: &AgentState,
    codes: &AgentCodes,
    ops: &[Value],
) -> Vec<String> {
    let mut lines = Vec::new();
    let mut checked: Option<Vec<(CheckReport, Option<CheckReport>)>> = None;
    // The items inside component copies, by scene: worked out once, and only when a waiver asks.
    let mut views: HashMap<&str, Option<CheckView>> = HashMap::new();
    for op in ops.iter().filter(|op| op["type"] == "waive_check") {
        let code = op["code"].as_str().unwrap_or_default();
        if GATE_WAIVERS.contains(&code) {
            continue;
        }
        let reports = checked.get_or_insert_with(|| {
            let facts = crate::check_facts::gather(svc, project_id, doc, state, None);
            let real = crate::critique::real_edit(state, doc);
            (doc.scenes.iter())
                .filter_map(|scene| {
                    let mut now = svc
                        .cached_data_check(project_id, revision, doc, scene, None, &facts)
                        .ok()?;
                    crate::check::append_audio_craft_findings(svc, doc, scene, &mut now, real);
                    Some((now, svc.last_full_check(project_id, &scene.id)))
                })
                .collect()
        });
        let data_rule = match kino_quality::rule_of(code) {
            Some(rule) => {
                !(rule.needs_pixels || rule.final_only || kino_quality::SEEN_RULES.contains(&code))
            }
            None => AUDIO_CRAFT_RULES.contains(&code) || code == GLYPHS_RULE,
        };
        if !data_rule && reports.iter().any(|(_, full)| full.is_none()) {
            continue;
        }
        let mut found = Vec::new();
        for (now, full) in reports.iter() {
            let report = if data_rule { Some(now) } else { full.as_ref() };
            let Some(report) = report else { continue };
            let hits = report.findings.iter().chain(&report.waived);
            found.extend(
                hits.filter(|f| f.rule == code)
                    .map(|f| (f, &report.scene_id)),
            );
        }
        let typed = match &op["target"] {
            Value::Array(many) => many.iter().filter_map(Value::as_str).collect(),
            one => Vec::from_iter(one.as_str()),
        };
        let idle: Vec<String> = typed
            .into_iter()
            .filter(|target| {
                !found
                    .iter()
                    .any(|(f, scene)| names(doc, scene, f, target, &mut views))
            })
            .map(|target| ref_name(target, codes))
            .collect();
        if idle.is_empty() {
            continue;
        }
        let mut places: Vec<String> = Vec::new();
        for (finding, scene) in &found {
            let place = crate::check::finding_ref(finding, scene, codes);
            if !places.contains(&place) {
                places.push(place);
            }
        }
        let more = places.len().saturating_sub(MOST_TARGETS);
        places.truncate(MOST_TARGETS);
        let now = if places.is_empty() {
            format!("no finding has {code} now")
        } else {
            let more = if more > 0 {
                format!(" and {more} more")
            } else {
                String::new()
            };
            format!("{code} is on {}{more}", places.join(", "))
        };
        lines.push(format!(
            "waive_check {code} on {} waives nothing: {now}",
            idle.join(", ")
        ));
    }
    lines
}

/// Whether a waiver on `target` reaches the finding.
fn names<'d>(
    doc: &'d Document,
    scene_id: &str,
    finding: &Finding,
    target: &str,
    views: &mut HashMap<&'d str, Option<CheckView>>,
) -> bool {
    let waiver = CheckWaiver {
        code: finding.rule.clone(),
        target: target.to_string(),
        reason: String::new(),
        detail: None,
        extra: Default::default(),
    };
    let one = std::slice::from_ref(&waiver);
    let Some(scene) = doc.scenes.iter().find(|scene| scene.id == scene_id) else {
        return false;
    };
    if !kino_quality::waivers_for(finding, scene, one)
        .used
        .is_empty()
    {
        return true;
    }
    // An item inside a component copy answers to the layer and the copy it came from.
    let view = views.entry(&scene.id).or_insert_with(|| {
        kino_quality::create_check_view(doc, scene_id, &Default::default()).ok()
    });
    view.as_ref().is_some_and(|view| {
        !kino_quality::waivers_for(finding, view, one)
            .used
            .is_empty()
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_waiver_names_its_target_as_check_prints_it() {
        let mut doc = kino_schema::create_document();
        doc.scenes[0].id = "scene-one".to_string();
        for (id, name) in [("id-a", "w3"), ("id-b", "w4")] {
            let mut layer = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, id);
            layer.name = name.to_string();
            doc.scenes[0].layers.push(layer);
        }
        doc.check_waivers = Some(
            serde_json::from_value(
                json!([{ "code": "reading_time", "target": "w3", "reason": "old spelling" }]),
            )
            .expect("waiver"),
        );
        let codes = crate::refs::assign_codes(&Default::default(), &doc, &Default::default());
        let resolver = RefResolver::new(&doc, &codes);
        let named = |op_type: &str, target: Value| {
            let mut op = Map::new();
            op.insert("code".to_string(), json!("reading_time"));
            op.insert("target".to_string(), target);
            let first = name_targets(&doc, &resolver, op_type, &mut op);
            first.map(|first| (op["target"].clone(), first))
        };
        let ids = |target: Value| named("waive_check", target).map(|(ids, _)| ids);
        assert_eq!(ids(json!("L2")), Ok(json!(["id-b"])));
        assert_eq!(
            ids(json!(["w4", "L2", "s1"])),
            Ok(json!(["id-b", "scene-one"]))
        );
        assert_eq!(ids(json!("w*")), Ok(json!(["id-a", "id-b"])));
        assert_eq!(ids(json!("scene-o*")), Ok(json!(["scene-one"])));
        for everything in ["all", "*", "**", "?*"] {
            assert_eq!(ids(json!(everything)), Ok(json!(["*"])));
        }
        // Layers this edit made before the waiver, and names with a space, are named too.
        let mut batch = RefResolver::new(&doc, &codes);
        batch.declare_layer("id-c", "scene-one", "w 5");
        batch.mark_removed(RefKind::Layer, "id-a");
        for (pattern, found) in [("w*", vec!["id-b", "id-c"]), ("w ?", vec!["id-c"])] {
            assert_eq!(
                target_ids(&batch, pattern),
                Ok(found.iter().map(|id| id.to_string()).collect())
            );
        }
        assert!(target_ids(&batch, "x*").is_err());
        let mut many = Map::new();
        many.insert("code".to_string(), json!("reading_time"));
        many.insert("targets".to_string(), json!(["w4", "s1"]));
        name_targets(&doc, &resolver, "waive_check", &mut many).expect("targets");
        assert_eq!(many.get("target"), Some(&json!(["id-b", "scene-one"])));
        assert!(!many.contains_key("targets"));
        assert_eq!(
            ids(json!("s1.background")),
            Ok(json!([BACKGROUND_OWNER_ID]))
        );
        assert!(ids(json!("nope")).is_err());
        // The one saved under a name goes when the finding is waived again, or unwaived.
        for op_type in ["waive_check", "unwaive_check"] {
            let (ids, first) = named(op_type, json!("w3")).expect("named");
            assert_eq!(ids, json!(["id-a"]));
            assert_eq!(first.expect("the old one goes")["target"], json!(["w3"]));
        }
    }
}
