//! The question before an agent records this Mac's screen (`project {action:"record"}`, step
//! start): "Record the Notes window for this video?". The person's own recordings from the app do
//! not come through here and never ask.
//!
//! What happens, in order:
//! 1. kino looks up what the start would film (recorder.rs `what_start_films`), so the question
//!    names the real app or screen.
//! 2. The person allowed the same thing for this video before: it goes on. That memory is their
//!    saved answer (kino-store `person_allowed`), kept per app, screen or area, and the microphone
//!    and the computer's sound count on their own. It ends when they later answer no to it, when
//!    the rule is set to Never, or when 200 newer answers have pushed theirs out.
//! 3. Otherwise the call waits for their answer (approvals.rs). Allow only saves the yes. The
//!    agent starts again when it is ready, so kino never records with no agent at work.

use kino_schema::ApprovalPolicy;
use kino_store::FILM_APP;
use serde_json::{Value, json};

use crate::AgentService;
use crate::approvals::{approval_for, ask, is_gated};
use crate::types::{AgentError, CallerContext, ToolResponse, ToolVerb};

/// `Ok` with the options to start with, held to the window or screen that was allowed; `Err` with
/// the answer to give instead (it waits for the person, or a rule says no).
pub(crate) async fn before_start(
    svc: &AgentService,
    caller: &CallerContext,
    input: &Value,
    options: &Value,
    project: Option<&str>,
) -> Result<Result<Value, ToolResponse>, AgentError> {
    if !is_gated(caller) {
        return Ok(Ok(options.clone()));
    }
    // The person pressed Allow just now, and that yes is saved. These words are the answer.
    if caller.approved.is_some() {
        return Ok(Err(ToolResponse::ok(
            json!({ "status": "allowed" }),
            "nothing records yet. Have the app ready, then send the same start again: it records at once.",
        )));
    }
    let policy = svc.dashboard_state().settings().policy_for(FILM_APP);
    // Never: refused before kino looks at any window.
    if policy == ApprovalPolicy::Deny {
        let asks = vec![ask(FILM_APP, "recording this Mac's screen", None)];
        let verb = ToolVerb::Project;
        if let Some(no) = approval_for(svc, caller, asks, project, verb, input, None).await? {
            return Ok(Err(no));
        }
    }
    // The app shows a question beside its video: with no video nobody would see it.
    if project.is_none() && policy == ApprovalPolicy::Ask {
        return Err(AgentError::InvalidInput(
            "kino asks the person beside a video before it records, and no video is open. Open or make one first (project {action:\"open\"} or {action:\"create\"}), then start again.".to_string(),
        ));
    }
    if let Some(id) = project
        && svc.store().get_project_readonly(id).await?.is_none()
    {
        return Err(AgentError::NotFound(format!("Project \"{id}\" not found.")));
    }

    let filmed = svc.recorder().what_start_films(svc, options).await?;
    let held = {
        let mut held = options.clone();
        held["target"] = filmed.target;
        held
    };
    let known = svc.dashboard_state();
    if project.is_some_and(|id| known.person_allowed(id, FILM_APP, &filmed.covers)) {
        return Ok(Ok(held));
    }
    let asks = vec![ask(FILM_APP, filmed.summary, Some(filmed.covers)).with_facts(filmed.facts)];
    let verb = ToolVerb::Project;
    let Some(mut answer) = approval_for(svc, caller, asks, project, verb, input, None).await?
    else {
        return Ok(Ok(held));
    };
    if answer.data["status"] == "awaiting_approval" {
        answer.text.push_str(
            "\nNothing records yet, also when they allow it: then have the app ready and send this start again.",
        );
    }
    Ok(Err(answer))
}
