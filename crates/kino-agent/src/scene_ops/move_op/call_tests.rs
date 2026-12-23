//! Tests of `move_op` through whole agent calls.

use serde_json::json;

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};

#[tokio::test]
async fn move_builds_from_the_scene_and_makes_itself_again_by_id() {
    let ws = TempWorkspace::new("move");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Move").await;
    let scene = async || {
        let saved = svc.store().get_project(&pid).await.unwrap().unwrap();
        saved.document.scenes[0].clone()
    };
    // A move on a layer of the agent's own, named by its name in the same edit.
    let made = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "add_layer", "layerType": "rectangle", "name": "Bar", "width": 400, "height": 12, "stroke": "#ffffff", "strokeWidth": 4 },
            { "op": "move", "name": "draw-on", "layer": "Bar", "at": 0.5 },
            { "op": "move", "name": "headline-write", "headline": "Ship it", "at": 1 },
        ] }),
    )
    .await;
    assert!(made.ok, "{}", made.text);
    assert!(made.text.contains("move draw-on"), "{}", made.text);
    let first = scene().await;
    let ids: Vec<&str> = first
        .moves
        .iter()
        .flatten()
        .map(|m| m.id.as_str())
        .collect();
    assert_eq!(ids, ["draw-on", "headline-write"]);
    let own = |scene: &kino_schema::Scene, id: &str| {
        let prefix = format!("{id}-");
        scene
            .layers
            .iter()
            .filter(|l| l.id == id || l.id.starts_with(&prefix))
            .count()
    };
    let written = own(&first, "headline-write");
    assert!(written > 0);

    // The same id again makes it again with the change: no second copy.
    let again = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "move", "name": "headline-write", "id": "headline-write", "headline": "Ship it now" },
        ] }),
    )
    .await;
    assert!(again.ok, "{}", again.text);
    assert!(again.text.contains("(made again)"), "{}", again.text);
    let second = scene().await;
    assert_eq!(second.moves.iter().flatten().count(), 2);
    assert_eq!(own(&second, "headline-write"), written);

    // An unknown move and a field of another move are refused, and nothing is saved.
    let wrong = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "move", "name": "draw-onn", "layer": "Bar" }] }),
    )
    .await;
    assert!(wrong.text.contains("draw-on"), "{}", wrong.text);
    let field = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "move", "name": "draw-on", "layer": "Bar", "headline": "No", "at": 0 }] }),
    )
    .await;
    assert!(
        field.text.contains("no field \"headline\""),
        "{}",
        field.text
    );
    assert_eq!(scene().await, second);

    // remove:true takes away its layers and the animations it put on yours.
    let gone = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "move", "name": "headline-write", "id": "headline-write", "remove": true },
            { "op": "move", "name": "draw-on", "id": "draw-on", "remove": true },
        ] }),
    )
    .await;
    assert!(gone.ok, "{}", gone.text);
    let third = scene().await;
    assert_eq!(third.moves.iter().flatten().count(), 0);
    assert_eq!(own(&third, "headline-write"), 0);
    let bar = third.layers.iter().find(|l| l.name == "Bar").unwrap();
    assert!(bar.animations.is_empty(), "{:?}", bar.animations);
}
