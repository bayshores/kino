//! Tests of `order` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project};
use crate::{CallerContext, ToolVerb};

#[tokio::test]
async fn a_briefed_video_finds_references_and_its_board_before_the_first_build() {
    let ws = TempWorkspace::new("order-gates");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let pid = create_sample_project(&svc, "Order").await;
    svc.agent_state()
        .update(&pid, |draft| {
            draft.brief = Some(json!({ "rev": 1, "fields": {} }));
        })
        .await
        .expect("brief");
    let set_length = json!({ "project": pid, "ops": [
        { "op": "update_scene", "properties": { "duration": 10.0 } }] });
    let lengthened = Box::pin(svc.call(ToolVerb::Edit, set_length, caller.clone()))
        .await
        .expect("length");
    assert!(lengthened.ok, "{}", lengthened.text);

    // status asks the brief's questions first (the original's nextMove), then the build refuses
    // with every open part.
    let st = Box::pin(svc.call(ToolVerb::Status, json!({ "project": pid }), caller.clone()))
        .await
        .expect("status");
    assert_eq!(st.data["step"], "ask about message, or guess it");
    assert!(
        st.text
            .contains("direction: brief r1, unconfirmed \u{b7} replies 0/"),
        "{}",
        st.text
    );
    let next = st.next.as_deref().unwrap_or("");
    assert!(next.starts_with("notes ") && next.contains("\"message\":\"<your guess: message>\""));
    let build = json!({ "project": pid, "ops": [
        { "op": "add_layer", "layerType": "text", "name": "Title", "properties": { "text": "Hi" } }] });
    let order = Box::pin(svc.call(ToolVerb::Edit, build.clone(), caller.clone()))
        .await
        .expect("order");
    assert_eq!(order.error_code.as_deref(), Some("order_needed"));
    assert!(
        order.text.contains(
            "Next: find 2 references (inspire). Then: study a reference (look); write 5 treatments."
        ),
        "{}",
        order.text
    );
    assert_eq!(order.data["nextCall"]["input"]["topic"], "inspire");
    assert!(order.text.contains("code:\"reference\""), "{}", order.text);
    let order_next = order.next.as_deref().expect("order next");
    let (order_verb, order_json) = order_next.split_once(' ').expect("verb json");
    assert_eq!(order_verb, "library");
    assert!(
        serde_json::from_str::<Value>(order_json).is_ok(),
        "{order_next}"
    );

    // The agent's search is kept in the call's one bookkeeping write; one search whose
    // results were not read asks for a second before anything else.
    let search = json!({ "project": pid, "topic": "inspire", "search": "night bus edit" });
    let searched = Box::pin(svc.call(ToolVerb::Library, search, caller.clone()))
        .await
        .expect("search");
    assert!(searched.ok, "{}", searched.text);
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(state.extra["refSearches"][0]["query"], "night bus edit");
    svc.agent_state()
        .update(&pid, |draft| {
            draft.extra.insert(
                "refSearches".into(),
                json!([{ "n": 1, "query": "night bus edit", "kind": "videos", "ids": ["yt:a", "yt:b"] }]),
            );
        })
        .await
        .expect("results");
    let compare = Box::pin(svc.call(ToolVerb::Edit, build.clone(), caller.clone()))
        .await
        .expect("compare");
    assert!(
        compare
            .text
            .contains("Next: compare: search again (0 of 2 read). Then: find 2 references"),
        "{}",
        compare.text
    );

    // Waived references: the storyboard comes before the cut, and before a draft.
    let waive = json!({ "project": pid, "ops": [
        { "op": "waive_check", "code": "reference", "target": "*", "reason": "a quick test" }] });
    let waived = Box::pin(svc.call(ToolVerb::Edit, waive, caller.clone()))
        .await
        .expect("waive");
    assert!(waived.ok, "{}", waived.text);

    // Then 5 treatments, saved through notes as the original stores them, and their pick.
    let write = Box::pin(svc.call(ToolVerb::Edit, build.clone(), caller.clone()))
        .await
        .expect("treatments");
    assert!(
        write.text.contains("Next: write 5 treatments."),
        "{}",
        write.text
    );
    let one = |idea: &str, who: &str, p: f64| json!({ "idea": idea, "who": who, "tension": "late?", "turn": "the bus", "move": "push in", "ending": "the stop", "type": format!("{who} sans"), "p": p, "source": "bus.mp4" });
    let five = json!([
        one("a", "Kai", 0.2),
        one("b", "bus", 0.4),
        one("c", "dog", 0.9),
        one("d", "city", 0.1),
        one("e", "rain", 0.3)
    ]);
    let save = |fields: Value| json!({ "project": pid, "action": "brief", "fields": fields });
    let ask = "Cut the Kai one for the night bus";
    let saved = Box::pin(svc.call(
        ToolVerb::Notes,
        save(json!({ "ask": ask, "treatments": five })),
        caller.clone(),
    ))
    .await
    .expect("save treatments");
    assert_eq!(saved.data["brief"]["treatments"]["shown"], json!([3, 0, 4]));
    // A line lands in brief.fields and raises the revision once, so the order sees it.
    let line = json!({ "message": { "text": "The \"Night Bus\" story", "by": "you", "quote": "night bus" } });
    let lined = Box::pin(svc.call(ToolVerb::Notes, save(line.clone()), caller.clone()))
        .await
        .expect("save a line");
    assert!(lined.ok, "{}", lined.text);
    assert!(
        lined.text.starts_with("brief r3 saved: message (you said)"),
        "{}",
        lined.text
    );
    assert_eq!(
        lined.data["brief"]["fields"]["message"]["quote"],
        "night bus"
    );
    assert!(lined.data["brief"].get("message").is_none());
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert!(crate::order::brief_saved(&state));
    assert_eq!(
        crate::order::named_things(&state),
        vec!["Night Bus".to_string()]
    );
    let again = Box::pin(svc.call(ToolVerb::Notes, save(line), caller.clone()))
        .await
        .expect("same line");
    assert!(
        again.text.starts_with("brief r3: no line changed"),
        "{}",
        again.text
    );
    let unsaid = json!({ "never": { "text": "no rain", "by": "you", "quote": "no rain" } });
    let refused = Box::pin(svc.call(ToolVerb::Notes, save(unsaid), caller.clone()))
        .await
        .expect("unsaid");
    assert_eq!(refused.error_code.as_deref(), Some("quote_not_said"));
    let bad = Box::pin(svc.call(
        ToolVerb::Notes,
        save(json!({ "treatments": [] })),
        caller.clone(),
    ))
    .await;
    assert!(bad.is_err() || !bad.as_ref().unwrap().ok);
    let pick = json!({ "treatments": { "pick": "B", "quote": "the Kai one" } });
    let picked = Box::pin(svc.call(ToolVerb::Notes, save(pick), caller.clone()))
        .await
        .expect("pick");
    assert_eq!(
        picked.data["brief"]["fields"]["idea"]["quote"],
        "the Kai one"
    );
    let spine = Box::pin(svc.call(ToolVerb::Edit, build.clone(), caller.clone()))
        .await
        .expect("spine");
    assert!(
        spine.text.contains("Next: save the signature and spine."),
        "{}",
        spine.text
    );
    assert_eq!(
        spine.data["nextCall"]["input"]["fields"]["style"]["spine"][1]["purpose"],
        "late?"
    );
    let skip = json!({ "project": pid, "ops": [
        { "op": "waive_check", "code": "treatments", "target": "*", "reason": "a quick test" }] });
    let skipped = Box::pin(svc.call(ToolVerb::Edit, skip, caller.clone()))
        .await
        .expect("waive treatments");
    assert!(skipped.ok, "{}", skipped.text);

    let board = Box::pin(svc.call(ToolVerb::Edit, build.clone(), caller.clone()))
        .await
        .expect("board");
    assert_eq!(board.error_code.as_deref(), Some("board_needed"));
    assert!(
        board.text.contains("Next: save the storyboard."),
        "{}",
        board.text
    );
    // The next call is a board that saves as it stands.
    let mut ready = board.data["nextCall"]["input"].clone();
    ready["project"] = json!(pid);
    ready["dryRun"] = json!(true);
    let sent = Box::pin(svc.call(ToolVerb::Edit, ready, caller.clone()))
        .await
        .expect("the ready board");
    assert!(sent.ok, "{} | {:?}", sent.text, board.next);
    // So is the one for a build that also changes the length, longer or shorter.
    for (length, said) in [(15.0, true), (9.0, false)] {
        let mut longer = build.clone();
        longer["ops"].as_array_mut().expect("ops").insert(
            0,
            json!({ "op": "update_scene", "properties": { "duration": length } }),
        );
        let refused = Box::pin(svc.call(ToolVerb::Edit, longer, caller.clone()))
            .await
            .expect("a build of another length");
        assert_eq!(refused.error_code.as_deref(), Some("board_needed"));
        let mut ready = refused.data["nextCall"]["input"].clone();
        ready["project"] = json!(pid);
        ready["dryRun"] = json!(true);
        let sent = Box::pin(svc.call(ToolVerb::Edit, ready, caller.clone()))
            .await
            .expect("the ready board of another length");
        assert!(sent.ok, "{} | {:?}", sent.text, refused.next);
        assert_eq!(
            sent.data["notes"]
                .to_string()
                .contains("the scene is now 15 s long, like the board (it was 10 s)"),
            said,
            "{}",
            sent.data["notes"]
        );
    }
    let draft = json!({ "project": pid, "quality": "draft", "format": "png" });
    let held = Box::pin(svc.call(ToolVerb::Render, draft, caller.clone()))
        .await
        .expect("draft");
    assert_eq!(held.error_code.as_deref(), Some("board_needed"));
    assert!(held.text.starts_with("A draft waits for the storyboard"));

    // The agent builds once a board round passed (the person's own calls pass the gates).
    svc.agent_state()
        .update(&pid, |draft| {
            draft
                .stops
                .push(json!({ "id": "C1", "kind": "board", "status": "approved",
                "question": "", "askedAt": "", "rev": 1 }));
        })
        .await
        .expect("approved board");
    let built = Box::pin(svc.call(ToolVerb::Edit, build, caller.clone()))
        .await
        .expect("built");
    assert!(built.ok, "{}", built.text);
    let st = Box::pin(svc.call(ToolVerb::Status, json!({ "project": pid }), caller.clone()))
        .await
        .expect("status after the board");
    assert!(
        st.text
            .contains("direction: C1 board approved \u{b7} replies "),
        "{}",
        st.text
    );

    // The agent's full check is saved for its revision (what makes the video built), in the
    // call's one bookkeeping write and never in the answer.
    let checked = Box::pin(svc.call(ToolVerb::Check, json!({ "project": pid }), caller.clone()))
        .await
        .expect("check");
    assert!(checked.data.get(crate::check::CHECKED_KEY).is_none());
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(state.checked.as_ref().unwrap()["rev"], checked.data["rev"]);
    // Pixel checks run by default; the header notes it only when skipped.
    assert_eq!(checked.data["pixels"], true, "{}", checked.text);
    assert!(checked.text.starts_with("rev "), "{}", checked.text);
    assert!(!checked.text.contains("pixels off"), "{}", checked.text);
    // rules:true repeats the Rules line; listen is true or false.
    let rules = Box::pin(svc.call(
        ToolVerb::Check,
        json!({ "project": pid, "rules": true, "pixels": false }),
        caller.clone(),
    ))
    .await
    .expect("check rules");
    assert!(
        rules.text.contains("\nRules: render checks ("),
        "{}",
        rules.text
    );
    assert!(rules.text.lines().next().unwrap().ends_with(" ms"));
    assert!(rules.text.contains(" · pixels off · "), "{}", rules.text);
    let listen = Box::pin(svc.call(
        ToolVerb::Check,
        json!({ "project": pid, "listen": "yes" }),
        caller,
    ))
    .await;
    assert!(listen.is_err() || !listen.unwrap().ok);
}
