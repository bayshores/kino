//! Tests of `layout_ops` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn layout_ops_align_distribute_stack_and_fit_layers() {
    let ws = TempWorkspace::new("layout-ops");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Layout").await;
    let rect = |name: &str, x: f64| {
        json!({ "op": "add_layer", "layerType": "rectangle", "name": name,
            "properties": { "x": x, "y": 100, "width": 200, "height": 120 } })
    };
    let made = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            rect("a", 0.0), rect("b", 500.0), rect("c", 600.0),
            { "op": "add_layer", "layerType": "text", "name": "wide", "properties": {
                "text": "A line too wide for its place", "x": 1100, "y": 600, "width": 1000, "height": 60, "fontSize": 48 } },
            { "op": "align", "layers": ["a", "b", "c"], "to": "top" },
            { "op": "distribute", "layers": ["a", "b", "c"], "axis": "x" },
            { "op": "stack", "layers": ["c", "a"], "direction": "down", "gap": 20, "slot": "A4:B6" },
            { "op": "fit", "layers": ["wide"] }
        ] }),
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
    let layer = |name: &str| {
        doc.scenes[0]
            .layers
            .iter()
            .find(|l| l.name == name)
            .cloned()
            .expect("layer")
    };
    let (a, b, c, wide) = (layer("a"), layer("b"), layer("c"), layer("wide"));
    let safe = kino_blocks::safe_area(1280.0, 720.0);
    let slot = kino_blocks::slot_box(1280.0, 720.0, "A4:B6", 0.0).expect("slot");
    // align: b sits on the top of the safe area.
    assert_eq!(b.y, safe.y);
    // distribute: b lands halfway, a and c keep the ends (0 and 600).
    assert_eq!(b.x, 300.0);
    // stack: c in the slot's corner, a under it 20 px down.
    assert_eq!((c.x, c.y), (slot.x, slot.y));
    assert_eq!((a.x, a.y), (slot.x, slot.y + 120.0 + 20.0));
    // fit: the wide text moved inside the safe area.
    assert!(wide.x >= safe.x && wide.x + wide.width <= safe.x + safe.width + 1.0);
    // Two layers are too few to distribute without within: refused, nothing saved.
    let few = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "distribute", "layers": ["a", "b"] }] }),
    )
    .await;
    assert!(!few.ok);
    assert!(few.text.contains("3 or more layers"), "{}", few.text);
    // align {align} still runs align_layers.
    let old = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "align", "layers": ["a", "b"], "align": "left" }] }),
    )
    .await;
    assert!(old.ok, "{}", old.text);
    assert!(old.text.contains("align_layers"), "{}", old.text);
    let help = svc
        .call(
            ToolVerb::Library,
            json!({ "topic": "op", "name": "fit" }),
            CallerContext::for_channel("test"),
        )
        .await
        .expect("library");
    assert!(help.text.contains("readable minimum"), "{}", help.text);
}

#[tokio::test]
async fn place_puts_a_layer_next_to_another_one_or_says_where_there_is_room() {
    let ws = TempWorkspace::new("place");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Place").await;
    let edit = async |ops: Value| edit_call(&svc, json!({ "project": pid, "ops": ops })).await;
    let at = async |name: &str| {
        let entry = svc.store().get_project(&pid).await.unwrap().unwrap();
        let layers = &entry.document.scenes[0].layers;
        let layer = layers.iter().find(|l| l.name == name).expect("layer");
        (layer.x, layer.y)
    };
    let size = json!({ "width": 200, "height": 100 });
    // Named, not measured: under the title by a gap, lined up with its start.
    let made = edit(json!([
        { "op": "add_layer", "layerType": "rectangle", "name": "title",
          "properties": { "x": 160, "y": 200, "width": 400, "height": 120 } },
        { "op": "add_layer", "layerType": "rectangle", "name": "line", "properties": size,
          "place": { "below": "title", "gap": 24 } },
        { "op": "add_layer", "layerType": "rectangle", "name": "tag", "properties": size,
          "place": { "right_of": "title", "gap": 40, "offset": [0, -6] } }
    ]))
    .await;
    assert!(made.ok, "{}", made.text);
    assert_eq!(at("line").await, (160.0, 344.0));
    assert_eq!(at("tag").await, (600.0, 204.0));
    // New words get a box of their own size, so the line under them clears them.
    let words = edit(json!([
        { "op": "add_layer", "layerType": "text", "name": "head",
          "properties": { "text": "Night drive", "x": 160, "y": 420, "fontSize": 104 } },
        { "op": "add_layer", "layerType": "text", "name": "sub", "properties":
          { "text": "the road is empty", "fontSize": 34 },
          "place": { "below": "head", "gap": 12, "align": "left" } }
    ]))
    .await;
    assert!(words.ok && !words.text.contains("wraps"), "{}", words.text);
    assert!(!words.text.contains("overlap"), "{}", words.text);
    let deleted = edit(json!([{ "op": "delete_layer", "layer": "head" },
        { "op": "delete_layer", "layer": "sub" }]))
    .await;
    assert!(deleted.ok, "{}", deleted.text);
    // No room on that side: refused with the sides that have it, and nothing moves.
    let off = edit(json!([{ "op": "place", "layers": ["tag"], "left_of": "title" }])).await;
    assert!(
        !off.ok && off.text.contains("There is room"),
        "{}",
        off.text
    );
    assert_eq!(at("tag").await, (600.0, 204.0));
    // A slot takes the middle of its box unless told otherwise.
    let slot = edit(json!([{ "op": "place", "layers": ["tag"], "slot": "center" }])).await;
    assert!(slot.ok, "{}", slot.text);
    let area = kino_blocks::slot_box(1280.0, 720.0, "center", 0.0).unwrap();
    let (x, y) = at("tag").await;
    assert!((x + 100.0 - area.x - area.width / 2.0).abs() < 0.01);
    assert!((y + 50.0 - area.y - area.height / 2.0).abs() < 0.01);
    // Landing across another layer is said.
    let cut = edit(
        json!([{ "op": "place", "layers": ["tag"], "right_of": "line", "gap": 0,
        "offset": [-30, 0] }, { "op": "place", "layers": ["tag"], "below": "title", "gap": 60 }]),
    )
    .await;
    assert!(cut.text.contains("cuts into line"), "{}", cut.text);
    // What this version cannot do, or a place with no place, is refused, never guessed.
    for (op, said) in [
        (
            json!({ "op": "place", "layers": ["tag"], "around": "title" }),
            "not built",
        ),
        (
            json!({ "op": "place", "layers": ["tag"] }),
            "needs one of below",
        ),
        (
            json!({ "op": "place", "layers": ["tag"], "slot": "Z9" }),
            "Unknown slot",
        ),
    ] {
        let refused = edit(json!([op])).await;
        assert!(
            !refused.ok && refused.text.contains(said),
            "{}",
            refused.text
        );
    }
}

#[tokio::test]
async fn snap_lines_up_with_what_is_near_only_when_asked() {
    let ws = TempWorkspace::new("snap");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Snap").await;
    let rect = |name: &str, x: f64, y: f64, width: f64| {
        json!({ "op": "add_layer", "layerType": "rectangle", "name": name,
            "properties": { "x": x, "y": y, "width": width, "height": 60 } })
    };
    let place = async |name: &str| {
        let entry = svc.store().get_project(&pid).await.unwrap().unwrap();
        let layers = &entry.document.scenes[0].layers;
        let layer = layers.iter().find(|l| l.name == name).expect("layer");
        (layer.x, layer.y)
    };
    let made = edit_call(
        &svc,
        json!({ "project": pid, "ops": [rect("logo", 200.0, 100.0, 300.0)] }),
    )
    .await;
    assert!(made.ok, "{}", made.text);
    // 5 px off the logo's left edge: the receipt says so and moves nothing.
    let near = edit_call(
        &svc,
        json!({ "project": pid, "ops": [rect("card", 205.0, 400.0, 180.0)] }),
    )
    .await;
    assert!(
        near.text.contains("card sits 5 px off logo's left edge"),
        "{}",
        near.text
    );
    assert_eq!(place("card").await, (205.0, 400.0));
    // Left alone, it is not named again.
    let other = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "update_layer", "layer": "card", "properties": { "opacity": 0.9 } }] }),
    )
    .await;
    assert!(other.ok && !other.text.contains("px off"), "{}", other.text);
    // snap: across onto the logo; nothing is near downward, so y stays.
    let snapped = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "snap", "layers": ["card"], "to": "logo" }] }),
    )
    .await;
    assert!(
        snapped.text.contains("snap: card on logo's left edge"),
        "{}",
        snapped.text
    );
    assert_eq!(place("card").await, (200.0, 400.0));
    // Far from everything, it stays and the receipt says so; no near miss is named.
    let far = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            rect("tag", 900.0, 560.0, 90.0), { "op": "snap", "layers": ["tag"] }] }),
    )
    .await;
    assert!(
        far.text.contains("tag stays, nothing to line up with"),
        "{}",
        far.text
    );
    assert!(!far.text.contains("px off"), "{}", far.text);
    assert_eq!(place("tag").await, (900.0, 560.0));
}
