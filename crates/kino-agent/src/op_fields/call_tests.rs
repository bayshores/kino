//! Tests of `op_fields` through whole agent calls.

use serde_json::json;

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};

#[tokio::test]
async fn edit_refuses_fields_kino_does_not_have_and_saves_nothing() {
    let ws = TempWorkspace::new("unknown-fields");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Fields").await;
    let made = edit_call(
        &svc,
        json!({ "project": pid, "ops": [{ "op": "add_text", "name": "Title", "text": "Hi" }] }),
    )
    .await;
    assert!(made.ok, "{}", made.text);
    assert_eq!(made.data["rev"], 2);

    // A layer property that is not a field is named, with the closest real one.
    let timed = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "update_layers", "layers": ["Title"], "properties": { "startTime": 3 } }
        ] }),
    )
    .await;
    assert!(!timed.ok);
    assert!(timed.text.contains("\"startTime\""), "{}", timed.text);
    let near = timed.data["suggestions"].as_array().expect("suggestions");
    assert!(!near.is_empty());
    let typo = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "update_layer", "layer": "Title", "properties": { "fontSise": 40 } }
        ] }),
    )
    .await;
    assert_eq!(typo.data["suggestions"][0], "fontSize");

    // An op field the op does not have is refused too.
    let flags = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "set_layer_flags", "layers": ["Title"], "hiden": true }
        ] }),
    )
    .await;
    assert!(!flags.ok);
    assert!(flags.text.contains("\"hiden\""), "{}", flags.text);

    // Nothing was saved: the next good edit still starts from revision 2.
    let good = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "update_layer", "layer": "Title", "properties": { "font-size": 40 } }
        ] }),
    )
    .await;
    assert!(good.ok, "{}", good.text);
    assert_eq!(good.data["beforeRev"], 2);
    assert!(good.text.contains("font-size -> fontSize"), "{}", good.text);
}
