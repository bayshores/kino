//! Tests of `scene_ops` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn edit_variants_make_scenes_beside_the_original_and_pick_one() {
    let ws = TempWorkspace::new("variants");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Variants").await;
    let composed = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{
            "op": "compose", "format": "16:9", "look": "crisp", "seed": 11,
            "beats": [{ "recipe": "hook-slam", "dur": 2.5, "text": "Stop guessing" }]
        }] }),
    )
    .await;
    assert!(composed.ok, "{}", composed.text);
    let made = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "variants", "scene": "s1", "vary": "layout", "count": 2 }] }),
    )
    .await;
    assert!(made.ok, "{}", made.text);
    let doc = svc
        .store()
        .get_project(&pid)
        .await
        .unwrap()
        .unwrap()
        .document;
    assert_eq!(doc.scenes.len(), 3);
    let first = doc.scenes[1].variant.clone().expect("variant");
    assert_eq!(first.of, doc.scenes[0].id);
    assert_eq!(doc.scenes[0].variant.as_ref().unwrap().label, "Original");

    // Pick one: it is marked, the others are not.
    let picked_id = doc.scenes[2].id.clone();
    let picked = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "pick_variant", "scene": picked_id }] }),
    )
    .await;
    assert!(picked.ok, "{}", picked.text);
    let doc = svc
        .store()
        .get_project(&pid)
        .await
        .unwrap()
        .unwrap()
        .document;
    let marks: Vec<Option<bool>> = doc
        .scenes
        .iter()
        .map(|s| s.variant.as_ref().and_then(|v| v.picked))
        .collect();
    assert_eq!(marks, vec![None, None, Some(true)]);

    // The layouts differ, the timing and size variants change what they name, and a scene
    // that is itself a variant has no variants of its own.
    assert_ne!(doc.scenes[0].layers, doc.scenes[1].layers);
    let more = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "variants", "scene": "s1", "vary": "timing", "count": 1 },
            { "op": "variants", "scene": "s1", "vary": "format", "formats": ["9:16"] },
        ] }),
    )
    .await;
    assert!(more.ok, "{}", more.text);
    let doc = svc.store().get_project(&pid).await.unwrap().unwrap();
    // New variants go right after the scene they come from.
    assert_eq!(doc.document.scenes[1].width, 1080.0);
    let label = |at: usize| doc.document.scenes[at].variant.clone().unwrap().label;
    assert_eq!(label(1), "Format 9:16");
    assert!(label(2).starts_with("Feel: "), "{}", label(2));
    let nested = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "variants", "scene": picked_id }] }),
    )
    .await;
    assert!(nested.text.contains("is a variant of"), "{}", nested.text);

    // vary "deck": each variant is built with one of the project's next decks, which the
    // variant keeps; the note says which cards it built.
    let decked = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "variants", "scene": "s1", "vary": "deck", "count": 2 }] }),
    )
    .await;
    assert!(decked.ok, "{}", decked.text);
    assert!(decked.text.contains(" built "), "{}", decked.text);
    let doc = svc.store().get_project(&pid).await.unwrap().unwrap();
    let decks: Vec<Value> = doc
        .document
        .scenes
        .iter()
        .filter_map(|s| {
            s.variant
                .as_ref()
                .filter(|v| v.vary == "deck" && v.of != s.id)
        })
        .filter_map(|v| v.deck.clone())
        .collect();
    assert_eq!(decks.len(), 2, "{}", decked.text);
    assert_ne!(decks[0]["seed"], decks[1]["seed"]);

    // Picking a deck variant makes its deal the project's at the next check, locked by the
    // pick.
    let deck_pick = doc
        .document
        .scenes
        .iter()
        .filter(|s| {
            s.variant
                .as_ref()
                .is_some_and(|v| v.vary == "deck" && v.of != s.id)
        })
        .nth(1)
        .map(|s| s.id.clone())
        .expect("a deck variant");
    let dealt = svc
        .call(
            ToolVerb::Notes,
            json!({ "project": pid, "action": "deck" }),
            CallerContext::for_channel("test"),
        )
        .await
        .expect("deal");
    assert!(dealt.ok, "{}", dealt.text);
    let picked = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "pick_variant", "scene": deck_pick }] }),
    )
    .await;
    assert!(picked.ok, "{}", picked.text);
    let checked = svc
        .call(
            ToolVerb::Check,
            json!({ "project": pid, "pixels": false }),
            CallerContext::for_channel("test"),
        )
        .await
        .expect("check");
    assert!(checked.ok, "{}", checked.text);
    let deck = svc
        .agent_state()
        .read(&pid)
        .await
        .unwrap()
        .deck
        .expect("deck");
    assert_eq!(deck["lockedBy"], "pick");
    assert_eq!(deck["seed"], decks[1]["seed"]);
    assert_eq!(deck["reroll"], decks[1]["reroll"]);
}

#[tokio::test]
async fn compose_draws_the_text_it_is_given_and_changes_only_what_is_named() {
    let ws = TempWorkspace::new("compose");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Compose").await;
    let scene = async || {
        let saved = svc.store().get_project(&pid).await.unwrap().unwrap();
        saved.document.scenes[0].clone()
    };
    let text = |scene: &kino_schema::Scene, id: &str| {
        let layer = scene.layers.iter().find(|layer| layer.id == id);
        layer.map(|layer| layer.text.clone())
    };
    // Two beats, and a layer of the agent's own in the same edit, timed on a beat's name.
    let made = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "compose", "type": "explainer", "duration": 8, "beats": [
                { "recipe": "headline-reveal", "id": "open", "text": "Plan less" },
                { "recipe": "hook-slam", "id": "slam", "text": "Make more", "transition": "push" },
            ] },
            { "op": "add_layer", "layerType": "rectangle", "id": "mine" },
        ] }),
    )
    .await;
    assert!(made.ok, "{}", made.text);
    let first = scene().await;
    assert_eq!(first.duration, 8.0);
    assert_eq!(text(&first, "open").as_deref(), Some("Plan less"));
    assert_eq!(text(&first, "slam").as_deref(), Some("Make more"));
    assert!(first.layers.iter().any(|layer| layer.id == "mine"));

    // A beat changed by its name composes the scene again; the rest stays.
    let changed = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "recipe", "name": "hook-slam", "id": "slam", "text": "Ship more" },
            { "op": "recipe", "name": "headline-reveal", "id": "late", "at": "with:slam+0.5", "text": "Right now" },
        ] }),
    )
    .await;
    assert!(changed.ok, "{}", changed.text);
    let second = scene().await;
    assert_eq!(text(&second, "open").as_deref(), Some("Plan less"));
    assert_eq!(text(&second, "slam").as_deref(), Some("Ship more"));
    assert!(second.layers.iter().any(|layer| layer.id == "mine"));
    assert!(second.layers.iter().any(|layer| layer.id == "late"));

    // A field the recipe does not have is refused by name, and nothing is saved.
    let wrong = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "recipe", "name": "hook-slam", "title": "No" }] }),
    )
    .await;
    assert!(wrong.text.contains("no field \"title\""), "{}", wrong.text);
    assert_eq!(scene().await, second);

    // On an empty white scene a recipe brings the background its text is read on; a push
    // moves between two recipes, and another look changes the background again.
    let plain = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "add_scene", "id": "plain", "background": "#ffffff" },
            { "op": "recipe", "name": "headline-reveal", "id": "a", "scene": "plain", "at": 0, "look": "editorial", "text": "First point" },
            { "op": "recipe", "name": "headline-reveal", "id": "b", "scene": "plain", "at": 2, "text": "Second point" },
            { "op": "recipe", "name": "push", "scene": "plain", "out": "a", "in": "b" },
        ] }),
    )
    .await;
    assert!(plain.ok, "{}", plain.text);
    assert!(plain.text.contains("background #"), "{}", plain.text);
    assert!(plain.text.contains("push: a \u{2192} b"), "{}", plain.text);
    let looked = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "apply_look", "scene": "plain", "look": "bold" }] }),
    )
    .await;
    assert!(looked.text.contains("#141414"), "{}", looked.text);
}

#[tokio::test]
async fn format_fills_a_whole_video_from_its_slots() {
    let ws = TempWorkspace::new("format");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Format").await;
    let format = kino_blocks::scene::video_formats::video_format("testimonial").unwrap();
    let slots: serde_json::Map<String, Value> = format
        .slots()
        .filter(|slot| slot.required || slot.key == "name")
        .map(|slot| (slot.key.to_string(), json!("Two words")))
        .collect();
    let made = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "format", "name": "testimonial", "slots": slots }] }),
    )
    .await;
    assert!(made.ok, "{}", made.text);
    let saved = svc.store().get_project(&pid).await.unwrap().unwrap();
    assert!(!saved.document.cues.unwrap_or_default().is_empty());
    let words = |layer: &kino_schema::Layer| layer.text.contains("Two words");
    assert!(saved.document.scenes[0].layers.iter().any(words));
}
