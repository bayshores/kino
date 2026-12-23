//! Tests of `stops` through whole agent calls.

use serde_json::json;

use crate::test_support::{TempWorkspace, create_sample_project, edit_call};
use crate::{
    AgentError, CallerContext, ToolResponse, ToolVerb, approval_mode, approvals, final_gates,
    order, stops,
};

#[tokio::test]
async fn stops_and_hold_block_writes_but_allow_reads() {
    let ws = TempWorkspace::new("gates");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let pid = create_sample_project(&svc, "Gate Test").await;

    // Place workspace on hold.
    svc.dashboard_state()
        .set_hold(true, "checking layout")
        .await
        .expect("set hold");

    // Status (read-only) still succeeds.
    let st = svc
        .call(ToolVerb::Status, json!({ "project": pid }), caller.clone())
        .await
        .expect("status during hold");
    assert!(st.ok);
    assert_eq!(st.data["held"], true);

    // Edit is blocked with Held error.
    let err = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [{ "op": "add_rect", "name": "Blocked" }] }),
            caller.clone(),
        )
        .await
        .expect_err("edit should be held");
    assert!(matches!(err, AgentError::Held(_)));

    // Release hold, then open a checkpoint stop.
    svc.dashboard_state()
        .set_hold(false, "")
        .await
        .expect("release hold");
    let built = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [{ "op": "add_rect", "name": "Card" }] }),
            caller.clone(),
        )
        .await
        .expect("edit before the stop");
    let built_rev = built.data["rev"].as_u64().expect("rev");
    // The sample video is under the 8 s the storyboard stop needs by default.
    let mut settings = svc.dashboard_state().settings();
    settings.limits.skip_board_under = 0;
    svc.dashboard_state()
        .replace_settings(settings)
        .await
        .expect("settings");
    let stop = svc
        .agent_state()
        .update(&pid, |draft| {
            stops::ask_stop(
                draft,
                stops::StopKind::Board,
                "Approve storyboard?",
                built_rev,
                None,
            )
        })
        .await
        .expect("ask stop");
    assert_eq!(stop.id, "C1");

    // Edit is blocked with Stopped error.
    let stop_err = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [{ "op": "add_rect", "name": "Blocked" }] }),
            caller.clone(),
        )
        .await
        .expect_err("edit should be stopped");
    assert!(matches!(stop_err, AgentError::Stopped(_)));

    // The person's chat reply, recorded with notes answer: refused when asked a moment ago, for
    // another revision or twice; the recorded approval unblocks edits.
    let rev = svc
        .store()
        .get_project_readonly(&pid)
        .await
        .expect("read")
        .expect("project")
        .revision;
    let answer = |rev: u64| json!({ "project": pid, "action": "answer", "id": "C1", "rev": rev, "words": "looks great", "read_as": "Approve" });
    svc.agent_state()
        .update(&pid, |draft| draft.stops[0]["rev"] = json!(rev))
        .await
        .expect("asked at this revision");
    // notes checkpoint {id:"board"} is the storyboard stop's own step: a brief comes first.
    let checkpoint = svc
        .call(
            ToolVerb::Notes,
            json!({ "project": pid, "action": "checkpoint", "id": "board" }),
            caller.clone(),
        )
        .await
        .expect("checkpoint");
    assert_eq!(
        checkpoint.data["error"], "brief_first",
        "{}",
        checkpoint.text
    );
    let fast = svc
        .call(ToolVerb::Notes, answer(rev), caller.clone())
        .await
        .expect("answer");
    assert_eq!(fast.data["error"], "too_fast", "{}", fast.text);
    svc.agent_state()
        .update(&pid, |draft| {
            draft.stops[0]["askedAt"] = json!("2026-01-01T00:00:00Z");
        })
        .await
        .expect("ask earlier");
    let stale = svc
        .call(ToolVerb::Notes, answer(rev + 4), caller.clone())
        .await
        .expect("answer");
    assert_eq!(stale.data["error"], "stale_rev");
    assert!(
        stale
            .text
            .contains(&format!("record their reply with rev:{rev}"))
    );
    let answered = svc
        .call(ToolVerb::Notes, answer(rev), caller.clone())
        .await
        .expect("answer");
    assert!(
        answered.text.starts_with("C1 board: approve, recorded"),
        "{}",
        answered.text
    );
    assert_eq!(answered.data["passed"], true);
    // The last stop passed on a built video: every gate left before the final render.
    assert_eq!(
        answered.text.lines().last(),
        Some(
            "to final: 1) library inspire (save 2; the final render runs look versus) 2) render final"
        ),
        "{}",
        answered.text
    );
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(state.stops[0]["status"], "approved");
    assert_eq!(state.stops[0]["answer"], "looks great");
    assert_eq!(state.stops[0]["readAs"], "approve");
    // Built and checked once: status says the same gates, and a final render's refusal lists
    // them with their calls after its own words (withOpenGates); the app's own render lists none.
    let state = svc
        .agent_state()
        .update(&pid, |draft| {
            draft.checked = Some(json!({ "rev": rev }));
            draft.clone()
        })
        .await
        .expect("checked");
    let st = svc
        .call(ToolVerb::Status, json!({ "project": pid }), caller.clone())
        .await
        .expect("status");
    assert!(
        st.text.lines().any(|line| line
            == "to final: 1) library inspire (save 2; the final render runs look versus) 2) render final"),
        "{}",
        st.text
    );
    let doc = svc
        .store()
        .get_project_readonly(&pid)
        .await
        .expect("read")
        .expect("project")
        .document;
    let settings = svc.dashboard_state().settings();
    let refuse = |caller: &CallerContext| {
        final_gates::with_open_gates(
            &svc,
            &pid,
            rev,
            &doc,
            &state,
            &settings,
            caller,
            false,
            ToolResponse::error("needs_open", "Not finished."),
        )
        .text
    };
    let listed = refuse(&caller);
    assert!(
        listed.starts_with("Not finished. A final render still needs: 1) clear needs_open 2) library inspire (save 2; the final render runs look versus): library {"),
        "{listed}"
    );
    assert!(listed.ends_with("} 3) render final."), "{listed}");
    assert_eq!(
        refuse(&CallerContext::for_channel("desktop")),
        "Not finished."
    );
    let again = svc
        .call(ToolVerb::Notes, answer(rev), caller.clone())
        .await
        .expect("answer");
    assert_eq!(again.data["error"], "answered");

    // A board saved before the shape answer: one boxed crop of a 1920x1080 file.
    let wide: kino_store::MediaRecord = serde_json::from_value(json!({ "id": "abc-1.mp4",
        "src": "/api/media/abc-1.mp4", "name": "wide.mp4", "mime": "video/mp4",
        "width": 1920, "height": 1080 }))
    .expect("record");
    svc.media()
        .write_record("abc-1.mp4", &wide)
        .await
        .expect("write record");
    let shot = json!({ "id": "S1", "cue": 0, "dur": 2, "pacing": "beat_cut",
        "media": "/api/media/abc-1.mp4", "in": 0, "crop": [0, 0, 100, 100], "subject": "none",
        "follow": "steady", "text": "none", "sound": "none", "why": "the hook" });
    let mut boarded = (*doc).clone();
    boarded.board = Some(
        serde_json::from_value(json!({ "rev": 1, "music": "none", "shots": [shot] }))
            .expect("board"),
    );
    let rev = svc
        .store()
        .update_project(&pid, boarded, rev, Default::default())
        .await
        .expect("board saved")
        .entry
        .revision;
    // A board redo names the shots it changes, from the shots the round showed.
    svc.agent_state()
        .update(&pid, |draft| {
            stops::ask_stop(draft, stops::StopKind::Board, "Again?", rev, None);
            let round = draft.stops.last_mut().expect("C2");
            round["shown"] = json!(["S1", "S2", "S3"]);
            round["askedAt"] = json!("2026-01-01T00:00:00Z");
            round["shape"] =
                json!({ "scene": "16:9", "footage": "landscape", "size": [1280, 720] });
        })
        .await
        .expect("ask C2");
    let redo = svc
        .call(
            ToolVerb::Notes,
            json!({ "project": pid, "action": "answer", "id": "C2", "rev": rev,
                "words": "shots 2 and 3 drag, trim them 2 s. Make it for my phone.", "read_as": "redo" }),
            caller.clone(),
        )
        .await
        .expect("redo");
    assert!(
        redo.text
            .contains("fix only what they named (shots 2 and 3), then ask again"),
        "{}",
        redo.text
    );
    // The shape they named: kino gives the scene that shape itself, in one edit.
    let reshaped = redo
        .text
        .lines()
        .find(|line| line.starts_with("shape: they named portrait: kino made"))
        .unwrap_or_else(|| panic!("{}", redo.text));
    assert!(
        reshaped.starts_with("shape: they named portrait: kino made s1 9:16 (720x1280), rev ")
            && reshaped.ends_with(". Undo: history."),
        "{reshaped}"
    );
    let scene = &svc
        .store()
        .get_project_readonly(&pid)
        .await
        .expect("read")
        .expect("project")
        .document
        .scenes[0];
    assert_eq!((scene.width, scene.height), (720.0, 1280.0));
    // The board's crop takes the new shape: the widest 9:16 window around its old center,
    // inside its file, in one more board revision.
    assert!(
        redo.text.contains("\nboard: 1 shot (1) re-framed to 9:16, each the widest window around its old crop's center (board r2, rev "),
        "{}",
        redo.text
    );
    let board = svc
        .store()
        .get_project_readonly(&pid)
        .await
        .expect("read")
        .expect("project")
        .document
        .board
        .clone()
        .expect("board");
    assert_eq!(
        (board.rev, &board.shots[0].crop),
        (2, &kino_schema::BoardCrop::Box([34.2, 0.0, 31.6, 100.0]))
    );
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert_eq!(state.stops[1]["named"], json!(["S2", "S3"]));

    let ok_edit = svc
        .call(
            ToolVerb::Edit,
            json!({ "project": pid, "ops": [{ "op": "add_rect", "name": "Unblocked" }] }),
            caller,
        )
        .await
        .expect("edit after approval");
    assert!(ok_edit.ok);
}

/// Turning Auto on lets go on what waits in the open project and Auto mode covers: the
/// checkpoint and the long export. Deleting the project and another project's export keep waiting.
#[tokio::test]
async fn turning_auto_on_releases_what_waits_in_this_project_only() {
    let ws = TempWorkspace::new("auto-release");
    let svc = ws.service();
    let auto = kino_schema::ApprovalMode::Auto;
    let mut settings = svc.dashboard_state().settings();
    settings.limits.final_render_frames = 10;
    settings.limits.skip_rough_under = 0;
    svc.dashboard_state()
        .replace_settings(settings)
        .await
        .expect("settings");
    let agent = CallerContext::for_channel("mcp");
    let other = create_sample_project(&svc, "Other").await;
    let pid = create_sample_project(&svc, "Open").await;
    for id in [&other, &pid] {
        let film = json!({ "project": id, "ops": [
            { "op": "update_scene", "properties": { "duration": 1.0, "width": 320, "height": 180 } },
            { "op": "add_layer", "layerType": "rectangle", "name": "Box", "properties": { "width": 80, "height": 80 } },
        ] });
        assert!(edit_call(&svc, film).await.ok);
    }
    let ask = |verb: ToolVerb, input: serde_json::Value| {
        let call = svc.call(verb, input, agent.clone());
        async move {
            let asked = call.await.expect("ask");
            assert_eq!(asked.data["status"], "awaiting_approval", "{}", asked.text);
            asked.data["id"].as_str().expect("id").to_string()
        }
    };
    let export = |pid: &str| json!({ "project": pid, "quality": "final" });
    let theirs = ask(ToolVerb::Render, export(&other)).await;
    let film = ask(ToolVerb::Render, export(&pid)).await;
    // It keeps the facts the question to the person names.
    let facts = svc.dashboard_state().get_approval(&film).expect("film");
    let facts = facts.spec.expect("facts");
    assert_eq!(
        (&facts["seconds"], &facts["part"]),
        (&json!(1.0), &json!(false))
    );
    let delete = json!({ "action": "delete", "project": pid });
    let delete = ask(ToolVerb::Project, delete).await;
    let stop = json!({ "id": "C1", "kind": "rough", "status": "waiting", "rev": 2,
        "question": "", "askedAt": "" });
    svc.agent_state()
        .update(&pid, |state| state.stops.push(stop))
        .await
        .expect("stop");

    // While the person holds the agents, only the stop goes on: no approved call can run.
    let dashboard = svc.dashboard_state();
    dashboard.set_hold(true, "").await.expect("hold");
    let first = approval_mode::set_approval_mode(&svc, auto, Some(&pid)).await;
    let first = first.expect("auto");
    assert_eq!(
        (first.stop.as_deref(), first.approvals.len()),
        (Some("C1"), 0)
    );
    dashboard.set_hold(false, "").await.expect("go on");
    let second = approval_mode::set_approval_mode(&svc, auto, Some(&pid)).await;
    let second = second.expect("auto again");
    let ids: Vec<&str> = second.approvals.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, [film.as_str()]);
    let film = dashboard.get_approval(&film).expect("film");
    assert_eq!(
        (film.status.as_str(), film.via.as_deref(), film.always),
        ("allowed", Some("auto"), Some(false))
    );
    assert!(film.result.is_some(), "its call ran");
    for waiting in [&delete, &theirs] {
        assert_eq!(dashboard.get_approval(waiting).unwrap().status, "pending");
    }
    assert_eq!(dashboard.settings().approval_mode, auto);

    // The agent that waited for the stop reads who let it go on: Auto mode, not the person.
    let wait = json!({ "project": pid, "action": "wait", "id": "C1", "seconds": 0 });
    let heard = svc.call(ToolVerb::Notes, wait, agent).await.expect("wait");
    assert_eq!(heard.data["status"], "allowed");
    assert!(heard.text.contains("Auto mode is on"), "{}", heard.text);
    assert!(!heard.text.contains("approved by the person"));
    // A call Auto mode let go on still meets the checks an agent's own call meets.
    let mut caller = CallerContext::for_channel("approved");
    caller.approved = Some(approvals::Approved {
        by_auto: true,
        ..Default::default()
    });
    assert!(!order::by_person(&caller));
    caller.approved = Some(approvals::Approved::default());
    assert!(order::by_person(&caller));
}
