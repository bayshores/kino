//! Tests of `layout_ops` through whole agent calls.

use serde_json::json;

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
