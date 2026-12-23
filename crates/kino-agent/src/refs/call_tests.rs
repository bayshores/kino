//! Tests of `refs` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project};
use crate::{CallerContext, ToolVerb, refs};

#[tokio::test]
async fn refs_short_codes_layer_job_and_gone_tracking() {
    let ws = TempWorkspace::new("refs");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let pid = create_sample_project(&svc, "Refs Test").await;

    let ed = svc
        .call(
            ToolVerb::Edit,
            json!({
                "project": pid,
                "ops": [
                    { "op": "add_text", "id": "cta", "name": "CTA", "text": "Try Now" },
                    { "op": "add_animation", "layer": "cta", "preset": "fade", "start": 0.0, "duration": 0.4 }
                ]
            }),
            caller.clone(),
        )
        .await
        .expect("add cta");
    assert!(ed.ok, "{}", ed.text);

    let entry = svc
        .store()
        .get_project_readonly(&pid)
        .await
        .unwrap()
        .unwrap();
    let state = svc.agent_state().read(&pid).await.unwrap();
    let resolver = refs::RefResolver::new(&entry.document, &state.codes);

    // Short code s1, L1, A1 and layer.job ("cta.in") all resolve cleanly.
    assert_eq!(
        resolver.resolve("s1", refs::RefKind::Scene).unwrap(),
        entry.document.scenes[0].id
    );
    assert_eq!(resolver.resolve("L1", refs::RefKind::Layer).unwrap(), "cta");
    let anim_id = resolver
        .resolve("cta.in", refs::RefKind::Animation)
        .unwrap();
    assert_eq!(
        resolver.resolve("A1", refs::RefKind::Animation).unwrap(),
        anim_id
    );

    // Deleting L1 moves its short code into `gone` without reusing L1 for the next layer.
    let del = svc
        .call(
            ToolVerb::Edit,
            json!({
                "project": pid,
                "ops": [
                    { "op": "delete_layer", "layer": "L1" },
                    { "op": "add_rect", "id": "card2", "name": "Card 2" }
                ]
            }),
            caller,
        )
        .await
        .expect("delete and add");
    assert!(del.ok);
    let state2 = svc.agent_state().read(&pid).await.unwrap();
    assert_eq!(
        state2.codes.by_id.get("card2").map(String::as_str),
        Some("L2")
    );
    assert_eq!(
        state2
            .codes
            .gone
            .as_ref()
            .and_then(|g| g.get("cta"))
            .map(String::as_str),
        Some("L1")
    );
}

#[tokio::test]
async fn names_are_looked_up_in_the_ops_scene_first_and_a_rebuilt_layer_keeps_its_code() {
    let ws = TempWorkspace::new("scene-first");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let pid = create_sample_project(&svc, "Scene First").await;
    let edit = |ops: Value| {
        svc.call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": ops }),
            caller.clone(),
        )
    };
    let first = edit(json!([
        { "op": "add_rect", "scene": "s1", "name": "card", "x": 100 },
        { "op": "add_scene", "id": "hall", "name": "Hall", "duration": 4 }
    ]))
    .await
    .expect("two scenes");
    assert!(first.ok, "{}", first.text);

    // The copy made earlier in the call, not the layer it came from.
    let copied = edit(json!([
        { "op": "copy_layers", "layers": ["card"], "fromScene": "s1", "scene": "hall" },
        { "op": "update_layer", "scene": "hall", "layer": "card", "x": 500 }
    ]))
    .await
    .expect("copy and move");
    assert!(copied.ok, "{}", copied.text);
    // Now the name is in both scenes: the scene the op gives decides.
    let moved = edit(json!([
        { "op": "update_layer", "scene": "s1", "layer": "card", "x": 700 },
        { "op": "waive_check", "code": "overlap", "scene": "s1", "targets": ["card"],
          "reason": "meant" }
    ]))
    .await
    .expect("the first scene's card");
    assert!(moved.ok, "{}", moved.text);
    let read = async || {
        let store = svc.store();
        let entry = store.get_project_readonly(&pid).await.unwrap().unwrap();
        let card = |scene: usize| {
            let layers = &entry.document.scenes[scene].layers;
            layers.iter().find(|l| l.name == "card").unwrap().clone()
        };
        let codes = svc.agent_state().read(&pid).await.unwrap().codes;
        (card(0), card(1), codes)
    };
    let (card, copy, codes) = read().await;
    assert_eq!((card.x, copy.x), (700.0, 500.0));
    let code = codes.by_id[&card.id].clone();

    // Deleted and added again under its name in one edit: a new layer with the old code.
    let rebuilt = edit(json!([
        { "op": "delete_layer", "scene": "s1", "layer": "card" },
        { "op": "add_rect", "scene": "s1", "name": "card", "x": 300 }
    ]))
    .await
    .expect("rebuild");
    assert!(rebuilt.ok, "{}", rebuilt.text);
    assert!(rebuilt.text.contains("waivers kept"), "{}", rebuilt.text);
    let (again, copy, codes) = read().await;
    assert_ne!(again.id, card.id);
    assert_eq!(codes.by_id[&again.id], code);
    assert_ne!(codes.by_id[&copy.id], code);
}
