//! `notes {action:"wait", id}`: the agent waits in the call while a stop waits in kino, and goes
//! on as soon as the person clicks Approve, Approve with note or Redo there. Read-only: it reads
//! the agent state (one file stat per check; the file is parsed again only when it changed) and
//! never writes.

use std::time::Duration;

use serde_json::{Value, json};

use crate::AgentService;
use crate::stop_record::takes_shape;
use crate::types::{AgentError, ToolResponse};

/// Seconds one call waits when `seconds` is not given: short enough for clients that end a tool
/// call after a minute.
const DEFAULT_WAIT_SECS: f64 = 50.0;
/// The longest one call waits.
const MAX_WAIT_SECS: f64 = 240.0;
const CHECK_EVERY: Duration = Duration::from_millis(500);

fn wait_call(id: &str) -> String {
    format!("notes {}", json!({ "action": "wait", "id": id }))
}

/// What the agent reads once the stop is answered. The inbox line kino wrote for this answer
/// (it says what to do next) is put above this answer by the call itself, so it is not repeated;
/// when it was read before, the answer says how the stop passed.
fn answered_text(state: &kino_store::AgentState, round: &Value, id: &str) -> String {
    let unread = state
        .inbox
        .iter()
        .any(|item| item["kind"] == "stop" && item["stopId"].as_str() == Some(id));
    if unread {
        format!("{id} was answered in kino (above).")
    } else {
        format!("{id}: {}.", crate::stop_answer::how_passed(round))
    }
}

pub(crate) async fn notes_wait(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let seconds = input
        .get("seconds")
        .and_then(Value::as_f64)
        .unwrap_or(DEFAULT_WAIT_SECS)
        .clamp(0.0, MAX_WAIT_SECS);
    let asked_id = input
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|id| !id.is_empty());
    let deadline = tokio::time::Instant::now() + Duration::from_secs_f64(seconds);
    loop {
        let state = svc.agent_state().read(project_id).await?;
        let round = match asked_id {
            // The id (C1), or the stop's name (rough): its latest round.
            Some(id) => state.stops.iter().rev().find(|round| {
                [&round["id"], &round["kind"]]
                    .iter()
                    .filter_map(|name| name.as_str())
                    .any(|name| name.eq_ignore_ascii_case(id))
            }),
            None => state
                .stops
                .iter()
                .rev()
                .find(|round| crate::stops::is_waiting(round) || takes_shape(round)),
        };
        let Some(round) = round else {
            return Ok(match asked_id {
                Some(id) => ToolResponse::error(
                    "not_found",
                    format!("kino never asked {id} in this project."),
                ),
                None => ToolResponse::ok(
                    json!({ "status": "nothing_waiting" }),
                    "Nothing waits for the person.",
                ),
            });
        };
        let id = round["id"].as_str().unwrap_or("").to_string();
        let status = round["status"].as_str().unwrap_or("").to_string();
        // Answered, but kino still gives the scene the shape they chose: not theirs to edit yet.
        let shaping = takes_shape(round);
        if status != "waiting" && !shaping {
            let text = answered_text(&state, round, &id);
            return Ok(ToolResponse::ok(
                json!({ "id": id, "status": status, "answer": round["answer"] }),
                text,
            ));
        }
        if tokio::time::Instant::now() >= deadline {
            let text = if shaping {
                format!(
                    "{id} was answered in kino; kino is still giving the scene the shape they chose."
                )
            } else {
                format!("{id} still waits for the person in kino.")
            };
            return Ok(
                ToolResponse::ok(json!({ "id": id, "status": "waiting" }), text)
                    .with_next(wait_call(&id)),
            );
        }
        tokio::time::sleep(CHECK_EVERY.min(deadline - tokio::time::Instant::now())).await;
    }
}
