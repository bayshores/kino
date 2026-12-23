//! Tests of `waiver_ops` through whole agent calls.

use serde_json::json;

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};

#[tokio::test]
async fn a_waiver_that_matches_nothing_says_where_its_code_is() {
    let ws = TempWorkspace::new("idle-waiver");
    let svc = ws.service();
    let pid = create_sample_project(&svc, "Waivers").await;
    let words = "Many more words than anyone could ever read in a fifth of a second";
    let made = edit_call(
        &svc,
        json!({ "project": pid, "ops": [
            { "op": "add_text", "name": "Quick", "text": words, "start": 1, "duration": 0.2 },
            { "op": "add_text", "name": "Slow", "text": "Hi", "y": 200 }
        ] }),
    )
    .await;
    assert!(made.ok, "{}", made.text);
    let waive = async |code: &str, target: &str| {
        let op = json!({ "op": "waive_check", "code": code, "target": target, "reason": "meant" });
        let done = edit_call(&svc, json!({ "project": pid, "ops": [op] })).await;
        assert!(done.ok, "{}", done.text);
        done.text
    };
    let text = waive("reading_time", "Slow").await;
    assert!(
        text.contains("waive_check reading_time on L2 waives nothing: reading_time is on L1"),
        "{text}"
    );
    let text = waive("jump_cut", "Slow").await;
    assert!(text.contains("no finding has jump_cut now"), "{text}");
    let text = waive("reading_time", "Quick").await;
    assert!(!text.contains("waives nothing"), "{text}");
}
