//! Tests of `render_jobs` through whole agent calls.

use serde_json::{Value, json};

use crate::test_support::{TempWorkspace, create_sample_project, edit_call, place_logo};
use crate::{CallerContext, ToolVerb};

/// A long final asks before any check, its answer starts the job and returns, a second start
/// joins it, and with nobody there the next one goes on by itself.
#[tokio::test]
async fn a_long_final_asks_first_and_its_answer_starts_one_job() {
    let ws = TempWorkspace::new("long-final");
    let svc = ws.service();
    let mut settings = svc.dashboard_state().settings();
    settings.limits.final_render_frames = 10;
    svc.dashboard_state()
        .replace_settings(settings)
        .await
        .expect("settings");
    let agent = CallerContext::for_channel("mcp");
    let pid = create_sample_project(&svc, "Long").await;
    let logo = place_logo(&ws, &svc, &pid).await;
    let set_up = json!({ "project": pid, "ops": [
        { "op": "update_scene", "properties": { "duration": 1.0, "width": 320, "height": 180, "background": "#203040" } },
        { "op": "add_layer", "layerType": "text", "name": "Line", "properties": {
            "text": "Hello there", "fontFamily": "Inter", "fontSize": 24, "color": "#ffffff" } },
        { "op": "add_layer", "layerType": "text", "name": "Fine", "properties": {
            "text": "Fine print", "fontFamily": "Inter", "fontSize": 3, "x": 40, "y": 140 } },
    ] });
    assert!(edit_call(&svc, set_up).await.ok);
    let out = ws.dir.join("long.mp4");
    let render = json!({ "project": pid, "quality": "final", "out": out });
    let start = || svc.call(ToolVerb::Render, render.clone(), agent.clone());
    // Auto mode does not ask for the render, unless the person's rule denies it; an agent
    // cannot turn it on itself.
    let grab = json!({ "action": "settings", "settings": { "approvalMode": "auto" } });
    let refused = svc.call(ToolVerb::Project, grab, agent.clone()).await;
    assert_eq!(
        refused.expect("refused").error_code.as_deref(),
        Some("person_only")
    );
    assert!(!svc.dashboard_state().settings().is_auto());
    let ask_mode = svc.dashboard_state().settings();
    let mut auto = ask_mode.clone();
    auto.approval_mode = kino_schema::ApprovalMode::Auto;
    let mut deny = auto.clone();
    deny.approvals
        .insert("final-render".into(), kino_schema::ApprovalPolicy::Deny);
    let render_in = async |settings| {
        let saved = svc.dashboard_state().replace_settings(settings).await;
        saved.expect("settings");
        start().await.expect("render")
    };
    let denied = render_in(deny).await;
    assert_eq!(
        denied.error_code.as_deref(),
        Some("denied"),
        "{}",
        denied.text
    );
    // A finding the check would refuse is open: the approval is still asked first.
    let asked = render_in(ask_mode.clone()).await;
    assert_eq!(asked.data["status"], "awaiting_approval", "{}", asked.text);
    // Over a file, auto mode asks about the file alone.
    std::fs::write(&out, "old").expect("old file");
    let over = render_in(auto.clone()).await;
    assert!(over.text.contains("Replace the file"), "{}", over.text);
    assert!(!over.text.contains("frames"), "{}", over.text);
    std::fs::remove_file(&out).expect("old file away");
    // Auto mode goes past the approval to the check itself.
    let went_on = render_in(auto).await;
    assert_eq!(
        went_on.error_code.as_deref(),
        Some("check_failed"),
        "{}",
        went_on.text
    );
    let saved = svc.dashboard_state().replace_settings(ask_mode).await;
    saved.expect("settings");
    let next = asked.next.as_deref().unwrap_or_default();
    assert!(next.contains("no_person"), "{next}");
    let fix = json!({ "project": pid, "ops": [
        { "op": "delete_layer", "layer": "Fine" },
        { "op": "waive_check", "code": "default_font", "target": "*", "reason": "the brand font is Inter" },
    ] });
    assert!(edit_call(&svc, fix).await.ok);
    if std::process::Command::new("ffmpeg")
        .arg("-version")
        .output()
        .is_err()
    {
        eprintln!("skipping the render half: no ffmpeg on PATH");
        return;
    }
    let asked = start().await.expect("ask again");
    let on_approval = |action: &str, id: &Value| {
        let input = json!({ "project": pid, "action": action, "job": id });
        svc.call(ToolVerb::Render, input, agent.clone())
    };
    // `wait` and `cancel` take the approval's id: it still waits, then it is withdrawn.
    let waiting = on_approval("wait", &asked.data["id"]).await.expect("wait");
    assert_eq!(waiting.data["status"], "pending", "{}", waiting.text);
    let gone = on_approval("cancel", &asked.data["id"])
        .await
        .expect("cancel");
    assert_eq!(gone.data["status"], "canceled", "{}", gone.text);
    let answer = |id: &Value| {
        json!({ "project": pid, "action": "answer", "id": id,
            "words": "nobody can answer during this run", "read_as": "no_person" })
    };
    // An approval that no longer waits does not record that nobody is there.
    let late = svc
        .call(ToolVerb::Notes, answer(&asked.data["id"]), agent.clone())
        .await
        .expect("late answer");
    assert!(!late.ok, "{}", late.text);
    let asked = start().await.expect("ask a third time");
    assert_eq!(asked.data["status"], "awaiting_approval", "{}", asked.text);
    let answer = answer(&asked.data["id"]);
    let going = svc
        .call(ToolVerb::Notes, answer, agent.clone())
        .await
        .expect("answer");
    assert!(
        going.ok && going.text.contains("not seen by a person"),
        "{}",
        going.text
    );
    let (_, job) = (going.text)
        .split_once(r#"render {action:"wait", job:""#)
        .expect("the job's call");
    let (job, _) = job.split_once('"').expect("its id");
    let joined = start().await.expect("join");
    assert!(joined.text.contains(job), "{job}: {}", joined.text);
    let wait = json!({ "project": pid, "action": "wait", "job": job });
    let done = svc
        .call(ToolVerb::Render, wait, agent.clone())
        .await
        .expect("wait");
    assert!(done.ok && done.text.contains(", 1.0 s, "), "{}", done.text);
    assert!(
        done.text.contains("No person saw: ") && done.text.contains("the final approval (Q"),
        "{}",
        done.text
    );
    let known = svc.dashboard_state().approvals(Some(&pid));
    assert!(known.iter().all(|a| a.status != "approved"), "{known:?}");
    // The approval's id finds the job it started.
    let same = on_approval("wait", &asked.data["id"]).await.expect("wait");
    assert_eq!(same.data["job"]["id"], job, "{}", same.text);
    // The person is back and allows the same revision again: that film was seen.
    let state = svc.agent_state();
    state
        .update(&pid, crate::nobody::person_is_here)
        .await
        .expect("back");
    let again = start().await.expect("ask the person");
    let allow = json!({ "project": pid, "action": "approve", "id": again.data["id"] });
    let person = CallerContext::for_channel("desktop");
    let allowed = svc
        .call(ToolVerb::Notes, allow, person)
        .await
        .expect("allow");
    assert!(allowed.ok, "{}", allowed.text);
    let seen = on_approval("wait", &again.data["id"]).await.expect("wait");
    assert!(
        seen.ok && !seen.text.contains("the final approval (Q"),
        "{}",
        seen.text
    );
    // The answer names the picture from disk nobody credited, with the call that does it.
    assert!(
        done.text
            .contains(r#"No credit: "logo.svg" came from outside"#)
            && done.text.contains(&logo),
        "{}",
        done.text
    );
}

/// kino counts the changes that did not clear a problem: what is worth a look goes out after
/// one, what is broken asks the person after two, and their yes lets this revision out. The
/// app and the agent read the same warning, with its spot marked.
#[tokio::test]
async fn a_stuck_final_asks_the_person_and_every_warning_shows_its_spot() {
    let ws = TempWorkspace::new("stuck-final");
    let svc = ws.service();
    let agent = CallerContext::for_channel("mcp");
    let pid = create_sample_project(&svc, "Stuck").await;
    let edit = async |ops: Value| {
        let input = json!({ "project": pid, "ops": ops });
        let done = svc.call(ToolVerb::Edit, input, agent.clone()).await;
        let done = done.expect("edit");
        assert!(done.ok, "{}", done.text);
    };
    edit(json!([
        { "op": "update_scene", "properties": { "duration": 1.0, "width": 640, "height": 360, "background": "#203040" } },
        { "op": "add_layer", "layerType": "text", "name": "Line", "properties": {
            "text": "Lorem ipsum", "fontFamily": "Inter", "fontSize": 40, "color": "#ffffff", "x": 200, "y": 120 } },
        { "op": "add_layer", "layerType": "text", "name": "Fine", "properties": {
            "text": "Small", "fontFamily": "Inter", "fontSize": 7, "color": "#ffffff", "x": 280, "y": 240 } },
        { "op": "waive_check", "code": "reference", "target": "*", "reason": "a quick test" },
    ]))
    .await;
    let render = json!({ "project": pid, "quality": "final", "format": "png", "out": ws.dir.join("stuck.png") });
    let start = || svc.call(ToolVerb::Render, render.clone(), agent.clone());
    let first = start().await.expect("first");
    assert_eq!(
        first.error_code.as_deref(),
        Some("check_failed"),
        "{}",
        first.text
    );
    assert!(
        first.text.contains("one try, then it goes out"),
        "{}",
        first.text
    );
    let now = crate::attention::read(&svc, &pid, None)
        .await
        .expect("attention");
    assert_eq!(now["lastStop"]["signal"]["level"], "fix");
    // The person sees what the agent excused, and why.
    assert_eq!(now["excused"][0]["reason"], "a quick test");
    let find = |now: &Value, rule: &str| {
        let all = now["warnings"].as_array().expect("warnings");
        let found = all.iter().find(|w| w["rule"] == rule);
        found
            .cloned()
            .unwrap_or_else(|| panic!("no {rule} in {now}"))
    };
    let small = find(&now, "type_min");
    assert_eq!(small["level"], "look");
    assert_eq!(small["layerName"], "Fine");
    assert!(small["box"].is_array() && small["why"].as_str().is_some_and(|w| !w.is_empty()));
    // The agent sees the spot with the id the list gives.
    let look = json!({ "project": pid, "mode": "frame", "ref": small["id"] });
    let shown = svc.call(ToolVerb::Look, look, agent.clone()).await;
    let shown = shown.expect("look");
    assert_eq!(shown.data["marked"], true, "{}", shown.text);
    assert!(shown.data["images"][0]["data"].is_string());
    // One change that did not help: small text goes out, the stand-in text does not.
    let nudge = async |x: i32| {
        edit(json!([{ "op": "update_layer", "layer": "Line", "properties": { "x": x } }])).await;
    };
    nudge(190).await;
    let second = start().await.expect("second");
    assert!(second.text.contains("do not repeat it"), "{}", second.text);
    assert!(!second.text.contains("type_min"), "{}", second.text);
    nudge(180).await;
    let third = start().await.expect("third");
    assert_eq!(third.data["status"], "awaiting_approval", "{}", third.text);
    assert_eq!(
        third.next.as_deref(),
        Some("render {\"quality\":\"draft\"}")
    );
    let now = crate::attention::read(&svc, &pid, None)
        .await
        .expect("attention");
    assert_eq!(now["waiting"][0]["onlyYou"], true);
    assert_eq!(find(&now, "placeholder_text")["waitingFor"], "person");
    assert_eq!(find(&now, "type_min")["waitingFor"], "nobody");
    let question = now["waiting"][0]["question"].as_str().expect("question");
    assert!(question.contains("(Line"), "{question}");
    // Asked again after an edit, for another reason: one question, not two. "remove" on the
    // waiver op takes the waiver back.
    edit(json!([{ "op": "waive_check", "code": "reference", "target": "*", "remove": true }]))
        .await;
    let bare = crate::attention::read(&svc, &pid, None)
        .await
        .expect("attention");
    assert_eq!(bare["excused"], json!([]));
    edit(json!([{ "op": "waive_check", "code": "reference", "target": "*", "reason": "a quick test" }])).await;
    let mut again = render.clone();
    again["why"] = json!("one more time");
    let asked = svc.call(ToolVerb::Render, again, agent.clone()).await;
    let asked = asked.expect("asked");
    assert_eq!(asked.data["status"], "awaiting_approval", "{}", asked.text);
    let now = crate::attention::read(&svc, &pid, None)
        .await
        .expect("attention");
    assert_eq!(now["waiting"].as_array().map(Vec::len), Some(1));
    let allow = now["waiting"][0]["allow"].clone();
    let click = CallerContext::for_channel("desktop");
    let done = svc
        .call(ToolVerb::Notes, allow, click)
        .await
        .expect("allow");
    assert!(done.ok, "{}", done.text);
    let id = now["waiting"][0]["id"].clone();
    let wait = json!({ "project": pid, "action": "wait", "job": id });
    let made = svc.call(ToolVerb::Render, wait, agent.clone()).await;
    let made = made.expect("wait");
    assert!(made.ok, "{}", made.text);
    assert!(ws.dir.join("stuck.png").exists(), "{}", made.text);
}
