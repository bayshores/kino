//! Tests of `nobody` through whole agent calls.

use serde_json::json;

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};
use crate::{CallerContext, ToolVerb, approval_mode};

#[tokio::test]
async fn a_stop_nobody_can_answer_goes_on_and_is_never_called_approved() {
    let ws = TempWorkspace::new("no-person");
    let svc = ws.service();
    let caller = CallerContext::for_channel("mcp");
    let pid = create_sample_project(&svc, "Nobody").await;
    let longer = json!({ "op": "update_scene", "properties": { "duration": 20.0 } });
    edit_call(&svc, json!({ "project": pid, "ops": [longer] })).await;
    svc.agent_state()
        .update(&pid, |draft| {
            draft
                .stops
                .push(json!({ "id": "C1", "kind": "rough", "status": "waiting",
                "question": "", "askedAt": "", "rev": 2 }));
        })
        .await
        .expect("stop");
    let answer = |words: &str| {
        let input = json!({ "project": pid, "action": "answer", "id": "rough", "words": words,
            "rev": 2, "read_as": "no_person" });
        svc.call(ToolVerb::Notes, input, caller.clone())
    };
    // It needs the task's own line.
    let short = answer("nobody").await.expect("short");
    assert!(
        !short.ok && short.text.contains("word for word"),
        "{}",
        short.text
    );
    let gone_on = answer("nobody can answer during this run")
        .await
        .expect("answer");
    assert!(gone_on.ok, "{}", gone_on.text);
    assert_eq!(gone_on.data["read_as"], "no person", "{}", gone_on.data);
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(crate::stops::unseen_stops(&state), ["rough (C1)"]);
    assert!(crate::brief_save::said_elsewhere(&state).is_empty());
    let status = svc
        .call(ToolVerb::Status, json!({ "project": pid }), caller.clone())
        .await
        .expect("status");
    assert!(
        status.text.contains("not seen by a person") && !status.text.contains("approved"),
        "{}",
        status.text
    );
    // No storyboard is saved, so status does not say to ask about one.
    assert!(!status.text.contains("\"id\":\"board\""), "{}", status.text);
    // The next stop is recorded by itself, until the person writes in the app.
    svc.agent_state()
        .update(&pid, |draft| {
            draft.brief = Some(json!({ "rev": 1, "fields": {} }));
            draft.next_stop = 2;
        })
        .await
        .expect("brief");
    let checkpoint = |kind: &str| {
        let input = json!({ "project": pid, "action": "checkpoint", "id": kind });
        svc.call(ToolVerb::Notes, input, caller.clone())
    };
    let color = checkpoint("color").await.expect("color");
    assert!(
        color.ok && color.text.contains("not seen by a person"),
        "{}",
        color.text
    );
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(crate::stops::unseen_stops(&state).len(), 2);
    let note = json!({ "project": pid, "action": "add", "text": "I am back" });
    let person = CallerContext::for_channel("desktop");
    let note = svc.call(ToolVerb::Notes, note, person).await.expect("note");
    assert!(note.ok, "{}", note.text);
    let sound = checkpoint("sound").await.expect("sound");
    assert_eq!(sound.data["status"], "waiting_for_you", "{}", sound.text);
    // A final passes the stops nobody can answer, but not the person's own from the app.
    svc.agent_state()
        .update(&pid, |draft| {
            draft.stops.retain(|stop| stop["kind"] != "sound");
            crate::nobody::remember(draft, "nobody can answer during this run", "C1");
        })
        .await
        .expect("away");
    let film = svc.store().get_project(&pid).await.expect("get");
    let film = film.expect("film");
    let mut settings = svc.dashboard_state().settings();
    settings.limits.skip_board_under = 60;
    for (channel, passed) in [("desktop", 0), ("mcp", 1)] {
        let caller = CallerContext::for_channel(channel);
        let on = (film.revision, &film.document);
        let lines = crate::nobody::pass_open_stops(&svc, &pid, &settings, on, &caller).await;
        assert_eq!(lines.expect("stops").len(), passed, "{channel}");
    }
    // In Auto mode the checkpoint goes on at once, and the agent reads that Auto mode let it.
    let auto = kino_schema::ApprovalMode::Auto;
    approval_mode::set_approval_mode(&svc, auto, None)
        .await
        .expect("auto");
    svc.agent_state()
        .update(&pid, |draft| draft.stops.clear())
        .await
        .expect("cleared");
    let sound = checkpoint("sound").await.expect("sound");
    assert_eq!(sound.data["status"], "allowed", "{}", sound.text);
    assert!(sound.text.contains("allowed (Auto mode)"), "{}", sound.text);
}
