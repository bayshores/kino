//! Names a waiver's target the way a finding does: check prints a layer's name or code, and a
//! finding carries its ID, so `waive_check` and `unwaive_check` turn one into the other.

use kino_anim::BACKGROUND_OWNER_ID;
use kino_schema::Document;
use serde_json::{Map, Value, json};

use crate::inspect_lists::{Picked, glob_matches};
use crate::refs::{RefKind, RefResolver};

type Refused = (String, Vec<String>);

/// Resolves the op's `target` to IDs. Returns an op to run before it: it drops the waivers an
/// older kino saved under the spelling the agent typed, which never matched a finding.
pub(crate) fn name_targets(
    doc: &Document,
    resolver: &RefResolver,
    op_type: &str,
    op: &mut Map<String, Value>,
) -> Result<Option<Value>, Refused> {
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
        match target_ids(doc, resolver, target) {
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

/// The IDs one typed target stands for.
fn target_ids(
    doc: &Document,
    resolver: &RefResolver,
    target: &str,
) -> Result<Vec<String>, Refused> {
    if target == "*" || target.eq_ignore_ascii_case("all") {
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
    let globbed: Vec<String> = glob_matches(doc, target)
        .unwrap_or_default()
        .iter()
        .filter_map(|picked| match picked {
            Picked::Layer(_, layer) => Some(layer.id.clone()),
            _ => None,
        })
        .collect();
    if globbed.is_empty() {
        return Err((problem.message, problem.suggestions));
    }
    Ok(globbed)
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
        assert_eq!(ids(json!("all")), Ok(json!(["*"])));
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
