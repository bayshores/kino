//! Tests of `note` through whole agent calls.

use serde_json::json;

use crate::test_support::{TempWorkspace, create_sample_project};
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn a_note_goes_working_fixed_and_back_and_always_holds_for_later_edits() {
    let ws = TempWorkspace::new("note-life");
    let svc = ws.service();
    let you = CallerContext::for_channel("desktop");
    let agent = CallerContext::for_channel("mcp");
    let pid = create_sample_project(&svc, "Note Life").await;
    let notes = |input: serde_json::Value, caller: CallerContext| {
        let svc = &svc;
        let mut input = input;
        input["project"] = json!(pid);
        async move { svc.call(ToolVerb::Notes, input, caller).await }
    };
    let note_of = |state: &kino_store::AgentState| state.notes[0].clone();
    notes(
        json!({ "action": "add", "text": "Bigger logo", "time": 1.0 }),
        you.clone(),
    )
    .await
    .expect("add");
    svc.agent_state()
        .update(&pid, |s| {
            s.inbox.push(json!({ "text": "N1", "noteId": "N1" }))
        })
        .await
        .expect("inbox");
    // The agent's next call reads the note: working.
    notes(json!({ "action": "list" }), agent.clone())
        .await
        .expect("list");
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(note_of(&state)["status"], "seen");
    // Its reply says fixed; Not yet sends it back with an inbox line the person's call keeps.
    notes(
        json!({ "action": "reply", "id": "N1", "text": "Done" }),
        agent.clone(),
    )
    .await
    .expect("reply");
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(note_of(&state)["status"], "addressed");
    // A note about a pointed range keeps [start, end] and starts at its time.
    let ranged = notes(
        json!({ "action": "add", "text": "Too slow here", "range": [2.1, 3.4] }),
        you.clone(),
    )
    .await
    .expect("range note");
    assert_eq!(ranged.data["note"]["range"], json!([2.1, 3.4]));
    assert_eq!(ranged.data["note"]["time"], json!(2.1));
    assert!(ranged.text.contains("@2.1-3.4"), "{}", ranged.text);
    let backwards = notes(
        json!({ "action": "add", "text": "x", "range": [3.0, 1.0] }),
        you.clone(),
    )
    .await;
    assert!(backwards.is_err());
    // A note pinned on the frame keeps its spot, and the agent reads where it points.
    let pinned = notes(
        json!({ "action": "add", "text": "Logo too big", "time": 1.0,
                "area": { "x": 640, "y": 360, "width": 1, "height": 1 } }),
        you.clone(),
    )
    .await
    .expect("pinned note");
    assert_eq!(pinned.data["note"]["point"], json!({ "x": 640, "y": 360 }));
    assert!(pinned.text.contains("area 640,360 1×1"), "{}", pinned.text);
    let listed = notes(json!({ "action": "list" }), agent.clone())
        .await
        .expect("list pinned");
    assert!(listed.text.contains("area 640,360 1×1"), "{}", listed.text);
    let bad_area = notes(
        json!({ "action": "add", "text": "x", "area": { "x": 1, "y": 1, "width": 0, "height": 1 } }),
        you.clone(),
    )
    .await;
    assert!(bad_area.is_err());
    notes(json!({ "action": "reopen", "id": "N1" }), you.clone())
        .await
        .expect("reopen");
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(note_of(&state)["status"], "open");
    assert!(state.inbox.iter().any(|i| i["text"] == "N1 not fixed yet"));
    // Always is the person's switch; Looks good closes the note and ends always.
    let refused = notes(
        json!({ "action": "always", "id": "N1", "on": true }),
        agent.clone(),
    )
    .await;
    assert!(refused.is_err());
    notes(
        json!({ "action": "always", "id": "N1", "on": true }),
        you.clone(),
    )
    .await
    .expect("always");
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(note_of(&state)["always"], true);
    notes(json!({ "action": "resolve", "id": "N1" }), you.clone())
        .await
        .expect("resolve");
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(note_of(&state)["status"], "resolved");
    assert_eq!(note_of(&state)["always"], false);
}
