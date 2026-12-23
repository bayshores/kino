//! Tests of `notes` through whole agent calls.

use serde_json::json;

use crate::test_support::{TempWorkspace, create_sample_project};
use crate::{CallerContext, ToolVerb, stops};

#[tokio::test]
async fn notes_answer_records_a_chat_approval_and_your_call() {
    let ws = TempWorkspace::new("answer-chat");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let pid = create_sample_project(&svc, "Answer Test").await;
    let pending = svc
        .dashboard_state()
        .request_approval(kino_store::ApprovalRequest {
            nobody: None,
            kinds: vec![kino_store::ApprovalKindSpec {
                kind: "test-kind".to_string(),
                summary: "a test call".to_string(),
                targets: None,
                spec: None,
            }],
            project_id: Some(pid.clone()),
            verb: "edit".to_string(),
            input: json!({}),
            client: None,
            agent: None,
            rev: None,
        })
        .await
        .expect("request");
    let kino_store::ApprovalDecision::Pending { id, .. } = pending else {
        panic!("pending approval");
    };
    let denied = svc
        .call(
            ToolVerb::Notes,
            json!({ "project": pid, "action": "answer", "id": id, "words": "no, leave it", "read_as": "no" }),
            caller.clone(),
        )
        .await
        .expect("answer approval");
    assert!(
        denied
            .text
            .starts_with(&format!("{id} denied in the chat: a test call"))
    );
    assert_eq!(denied.data["status"], "denied");
    let stored = svc.dashboard_state().get_approval(&id).expect("approval");
    assert_eq!(stored.via.as_deref(), Some("chat"));
    assert_eq!(stored.words.as_deref(), Some("no, leave it"));

    // "your call" on the treatment pick: refused before the treatments, then kept in the brief's log.
    let your_call = json!({ "project": pid, "action": "answer", "id": "treatments", "words": "your call", "read_as": "your_call" });
    let early = svc
        .call(ToolVerb::Notes, your_call.clone(), caller.clone())
        .await
        .expect("answer");
    assert!(
        early.text.starts_with("Save the 5 treatments first"),
        "{}",
        early.text
    );
    svc.agent_state()
        .update(&pid, |draft| {
            draft.brief = Some(json!({ "rev": 1, "fields": {}, "log": [], "treatments": { "list": [{ "idea": "a" }] } }));
        })
        .await
        .expect("treatments");
    let left = svc
        .call(ToolVerb::Notes, your_call, caller)
        .await
        .expect("answer");
    assert_eq!(left.data["status"], "your_call", "{}", left.text);
    let state = svc.agent_state().read(&pid).await.expect("state");
    assert!(crate::treatments::pick_left_to_agent(
        state.brief.as_ref().expect("brief")
    ));
}

#[tokio::test]
async fn notes_wait_goes_on_when_the_person_answers_in_kino() {
    let ws = TempWorkspace::new("wait-stop");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let pid = create_sample_project(&svc, "Wait Test").await;
    svc.agent_state()
        .update(&pid, |draft| {
            draft
                .stops
                .push(json!({ "id": "C1", "kind": "rough", "status": "waiting",
                "question": "", "askedAt": "", "rev": 1 }));
        })
        .await
        .expect("stop");
    let wait = json!({ "project": pid, "action": "wait", "id": "C1", "seconds": 0 });
    let waiting = svc
        .call(ToolVerb::Notes, wait.clone(), caller.clone())
        .await
        .expect("wait");
    assert_eq!(
        (waiting.data["status"].as_str(), waiting.next.as_deref()),
        (
            Some("waiting"),
            Some("notes {\"action\":\"wait\",\"id\":\"C1\"}")
        ),
        "{}",
        waiting.text
    );
    // The person clicks Approve in kino (the app's own process writes the answer).
    svc.agent_state()
        .update(&pid, |draft| {
            let on = stops::AnsweredOn {
                doc: None,
                rev: 1,
                work: None,
            };
            let settings = kino_schema::DashboardSettings::default();
            stops::dashboard_answer(
                draft,
                &settings,
                &on,
                "C1",
                stops::StopDecision::Approve,
                None,
            )
            .expect("answer");
        })
        .await
        .expect("answered");
    let answered = svc.call(ToolVerb::Notes, wait, caller).await.expect("wait");
    assert_eq!(answered.data["status"], "approved");
    assert_eq!(
        answered.text,
        "[inbox] C1 rough approved by the person in kino. Go on.\nC1 was answered in kino (above)."
    );
}

#[tokio::test]
async fn notes_plan_done_and_withdraw() {
    let ws = TempWorkspace::new("plan-withdraw");
    let svc = ws.service();
    let caller = CallerContext::for_channel("test");
    let pid = create_sample_project(&svc, "Plan Test").await;
    let plan = svc
        .call(
            ToolVerb::Notes,
            json!({ "project": pid, "action": "set_plan", "steps": "Brief, Build, Render" }),
            caller.clone(),
        )
        .await
        .expect("plan");
    assert_eq!(plan.text, "plan saved: 0/3 done \u{b7} now: Brief");
    let ticked = svc
        .call(
            ToolVerb::Notes,
            json!({ "project": pid, "action": "plan_done", "step": "build" }),
            caller.clone(),
        )
        .await
        .expect("plan_done");
    assert_eq!(ticked.text, "plan saved: 1/3 done \u{b7} now: Brief");

    svc.agent_state()
        .update(&pid, |draft| {
            crate::tries::create_try_round(
                draft,
                &json!({ "question": "Which length?", "options": ["15 s", "30 s"] }),
            )
        })
        .await
        .expect("state")
        .expect("ask");
    let withdraw = json!({ "project": pid, "action": "withdraw", "id": "t1" });
    let taken = svc
        .call(ToolVerb::Notes, withdraw.clone(), caller.clone())
        .await
        .expect("withdraw");
    assert_eq!(
        taken.text,
        "T1 withdrawn: the app no longer shows it, and a wait on it returns. No question waits in the app now."
    );
    let again = svc
        .call(ToolVerb::Notes, withdraw, caller)
        .await
        .expect("withdraw");
    assert_eq!(again.text, "question T1 is already withdrawn, not waiting.");
}
