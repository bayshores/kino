//! Tests of `library` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project};
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn every_recipe_on_a_field_page_applies() {
    let ws = TempWorkspace::new("field-pages");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Field pages").await;
    let call = |verb, input| svc.call(verb, input, CallerContext::for_channel("test"));
    let base = json!([
        { "op": "add_layer", "layerType": "rectangle", "name": "footage", "properties": { "x": 0, "y": 0, "width": 1280, "height": 720 } },
        { "op": "add_layer", "layerType": "text", "name": "title", "properties": { "text": "Night", "x": 200, "y": 200, "width": 800, "height": 200 } },
        { "op": "add_layer", "layerType": "ellipse", "name": "sun", "properties": { "x": 900, "y": 80, "width": 90, "height": 90 } },
        { "op": "add_layer", "layerType": "rectangle", "name": "panel", "properties": { "x": 560, "y": 200, "width": 300, "height": 300 } },
        { "op": "set_cue", "name": "beat-8", "at": 2 },
    ]);
    let saved = call(ToolVerb::Edit, json!({ "project": pid, "ops": base }))
        .await
        .expect("base layers");
    assert!(saved.ok, "{}", saved.text);
    let mut ran = 0;
    for line in include_str!("../field_pages.md").lines() {
        let Some((name, ops)) = line
            .strip_prefix("- ")
            .and_then(|line| line.split_once(": ["))
            .filter(|(_, ops)| ops.starts_with("{\"op\""))
        else {
            continue;
        };
        let ops: Value =
            serde_json::from_str(&format!("[{ops}")).unwrap_or_else(|why| panic!("{name}: {why}"));
        let tried = call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": ops, "dry_run": true }),
        )
        .await;
        match tried {
            Ok(answer) => assert!(answer.ok, "{name}: {}", answer.text),
            Err(why) => panic!("{name}: {why}"),
        }
        ran += 1;
    }
    assert_eq!(ran, 28);
    let page = call(
        ToolVerb::Library,
        json!({ "topic": "rules", "name": "light", "search": "god-rays" }),
    )
    .await
    .expect("light page");
    assert!(page.text.contains("centerX") && !page.text.contains("rim-light: a thin"));
}
