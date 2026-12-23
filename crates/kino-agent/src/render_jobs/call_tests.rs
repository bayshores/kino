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
    // A finding the check would refuse is open: the approval is still asked first.
    let asked = start().await.expect("ask");
    assert_eq!(asked.data["status"], "awaiting_approval", "{}", asked.text);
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
