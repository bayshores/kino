//! Gated agent calls that require user approval first: deleting a project or folder, a share
//! link, and the like. The call answers
//! `awaiting_approval`; when the person allows it in the app, the stored call runs again with that
//! approval (`run_approved`), so it goes through.

use std::collections::BTreeMap;
use std::future::Future;
use std::pin::Pin;
use std::str::FromStr;

use kino_store::{
    ApprovalDecision, ApprovalKindSpec, ApprovalRecord, ApprovalRequest, ApprovedRunReply,
    ShareLinkPayload,
};
use serde_json::{Value, json};

use crate::AgentService;
use crate::types::{AgentError, CallerContext, ToolResponse, ToolVerb};

/// What an allowed approval covers when its call runs again.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Approved {
    pub id: String,
    pub kinds: Vec<String>,
    pub targets: BTreeMap<String, Vec<String>>,
    pub rev: Option<u64>,
    /// Auto mode allowed it, not a person (CallerContext::person_approved).
    #[serde(default)]
    pub by_auto: bool,
}

/// One thing the person is asked to allow.
pub fn ask(
    kind: &str,
    summary: impl Into<String>,
    targets: Option<Vec<String>>,
) -> ApprovalKindSpec {
    ApprovalKindSpec {
        kind: kind.to_string(),
        summary: summary.into(),
        targets,
        spec: None,
    }
}

/// What only the person's own click allows, never their words told by an agent: what cannot be
/// taken back, reaches other people, costs money, or goes out with known problems.
pub fn only_person(kind: &str) -> bool {
    matches!(
        kind,
        "delete-scene"
            | "delete-project"
            | "overwrite-export"
            | "share-link"
            | "crew-budget"
            // A button pressed while filming that sends, deletes, pays, publishes or invites.
            | kino_store::FILM_RISKY
            | crate::final_tries::EXPORT_ANYWAY
    )
}

/// Calls from an agent ask; the person's own calls (the app, the dashboard) and tests do not.
pub(crate) fn asks_person(caller: &CallerContext) -> bool {
    matches!(caller.channel.as_str(), "mcp" | "cli" | "http")
}

/// True when a guarded call from `caller` needs the person: an agent's own call, or one that runs
/// again after an answer (which covers only what was allowed).
pub(crate) fn is_gated(caller: &CallerContext) -> bool {
    caller.approved.is_some() || asks_person(caller)
}

/// None when the call may go ahead; otherwise the answer to give (waiting for the person).
pub async fn approval_for(
    svc: &AgentService,
    caller: &CallerContext,
    asks: Vec<ApprovalKindSpec>,
    project_id: Option<&str>,
    verb: ToolVerb,
    input: &Value,
    rev: Option<u64>,
) -> Result<Option<ToolResponse>, AgentError> {
    let approved = caller.approved.as_ref();
    let changed =
        matches!((rev, approved.and_then(|a| a.rev)), (Some(now), Some(then)) if now != then);
    let covered = |entry: &ApprovalKindSpec| {
        let Some(a) = approved.filter(|_| !changed) else {
            return false;
        };
        if !a.kinds.contains(&entry.kind) {
            return false;
        }
        let seen = a.targets.get(&entry.kind);
        entry
            .targets
            .as_ref()
            .is_none_or(|ids| ids.iter().all(|id| seen.is_some_and(|s| s.contains(id))))
    };
    let settings = svc.dashboard_state().settings();
    let mut needed: Vec<ApprovalKindSpec> = asks.into_iter().filter(|a| !covered(a)).collect();
    // Auto mode asks only about what it must, also when one call asks for two things.
    if !needed.iter().all(|a| settings.allowed_by_auto(&a.kind)) {
        needed.retain(|a| !settings.allowed_by_auto(&a.kind));
    }
    if needed.is_empty() || !is_gated(caller) {
        return Ok(None);
    }
    // A final render or a large import goes on when nobody can answer during this job.
    let kinds: Vec<String> = needed.iter().map(|a| a.kind.clone()).collect();
    let own_click = kinds.iter().any(|kind| only_person(kind));
    let unseen = crate::nobody::may_go_on(&kinds, input, &svc.config().data_dir);
    let nobody = match project_id.filter(|_| unseen) {
        Some(id) => {
            let state = svc.agent_state().read(id).await?;
            crate::nobody::words(&state).map(str::to_string)
        }
        None => None,
    };
    let decision = svc
        .dashboard_state()
        .request_approval(ApprovalRequest {
            nobody,
            kinds: needed,
            project_id: project_id.map(ToString::to_string),
            verb: verb.to_string(),
            input: input.clone(),
            client: caller.client.clone(),
            agent: caller
                .agent_name
                .as_ref()
                .map(|name| json!({ "name": name, "session": caller.session_id })),
            rev,
        })
        .await?;
    match decision {
        ApprovalDecision::Allowed { .. } => Ok(None),
        ApprovalDecision::Denied { kind, summary } => {
            let mut refused = ToolResponse::error(
                "denied",
                format!("The person's settings do not allow this: {summary}"),
            )
            .with_next("Do not retry. Leave a note (notes add) if you need it.");
            if let Some(data) = refused.data.as_object_mut() {
                data.insert("kind".into(), json!(kind));
            }
            Ok(Some(refused))
        }
        ApprovalDecision::Pending {
            id,
            summary,
            rev,
            replaced,
        } => {
            svc.emit_event(json!({ "type": "approval_requested", "projectId": project_id, "id": id, "summary": summary }));
            let renders = rev.map_or(String::new(), |r| {
                format!("Allowing it renders rev {r}; after an edit it asks again. ")
            });
            let nobody = if unseen {
                " Only when your task says nobody can answer: words: that line of the task, read_as:\"no_person\"."
            } else {
                ""
            };
            let next = if own_click {
                format!(
                    "Tell the person in one line what waits (Allow or Deny on {id} in the kino app). Only their own click allows it: a yes in the chat does not count here. Go on with the rest; the answer arrives in your inbox."
                )
            } else {
                format!(
                    "Ask the person in the chat now, in one line (what it is, and \"allow it?\"): they answer it in the kino app or in the chat (record a chat answer with notes {{action:\"answer\", id:\"{id}\", words:\"<their words>\", read_as:\"approve\"}}).{nobody} {renders}Keep working or end your turn; the answer arrives in your inbox."
                )
            };
            let text = match approved {
                None => format!("awaiting_approval {id}: {summary}"),
                Some(a) if changed => format!(
                    "Not run: the project changed since {} (rev {}, now rev {}), so it asks again as {id}: {summary}",
                    a.id,
                    a.rev.unwrap_or_default(),
                    rev.unwrap_or_default()
                ),
                Some(_) => format!(
                    "Not run: it would now do more than the approval named, so it asks again as {id}: {summary}"
                ),
            };
            let mut data = json!({ "status": "awaiting_approval", "id": id, "summary": summary, "onlyPerson": own_click });
            // Where the agent's app can show a question, kino asks it there too.
            let call = |action: &str| {
                let mut call = json!({ "action": action, "id": id });
                if let Some(project) = project_id {
                    call["project"] = json!(project);
                }
                call
            };
            data["question"] = crate::signal::question(
                &if summary.contains('?') {
                    format!("kino: {summary}")
                } else {
                    format!("kino: allow {summary}?")
                },
                call("approve"),
                Some(call("reject")),
                json!({ "approval": id }),
            );
            if let Some(r) = rev {
                data["rev"] = json!(r);
            }
            if let Some(old) = replaced {
                data["replaced"] = json!(old);
            }
            Ok(Some(ToolResponse::ok(data, text).with_next(next)))
        }
    }
}

/// Tells the waiting agent the answer in its inbox, with what the allowed call said ("Q1 allowed:
/// recording ..."). Not for an answer the agent itself brought from the chat: it reads that reply.
pub async fn tell_agent(svc: &AgentService, answered: &ApprovalRecord) {
    let Some(project_id) = answered.project_id.as_deref() else {
        return;
    };
    // A deleted video has no inbox any more, and writing to it would make its state file again.
    if answered.status == "allowed" && answered.all_kinds().iter().any(|k| k == "delete-project") {
        return;
    }
    let id = &answered.id;
    let by = if answered.via.as_deref() == Some(kino_store::VIA_AUTO) {
        " by Auto mode"
    } else {
        ""
    };
    let mut text = match (answered.status.as_str(), &answered.result) {
        ("allowed", Some(result)) if result.is_error => {
            format!("{id} allowed{by}, but it did not run: {}", result.text)
        }
        ("allowed", Some(result)) => format!("{id} allowed{by}: {}", result.text),
        // An import is not run here: the agent sends it again itself.
        ("allowed", None) => format!("{id} allowed{by}: send the same import again."),
        ("denied", _) => format!(
            "{id} denied: {}. Do not send it again; ask the person what they want instead.",
            answered.summary
        ),
        _ => return,
    };
    if !answered.note.is_empty() {
        text.push_str(&format!(" They said: {}", answered.note));
    }
    let line = crate::notes::inbox_entry("approval", text);
    let told = svc
        .agent_state()
        .update(project_id, |state| state.inbox.push(line));
    // The answer itself is saved either way, and `render {action:"wait", job:"Q1"}` shows it.
    let _ = told.await;
}

/// Runs an allowed approval's stored call again, covered by that approval.
pub fn run_approved(
    svc: &AgentService,
    entry: ApprovalRecord,
) -> Pin<Box<dyn Future<Output = ApprovedRunReply> + Send + '_>> {
    // Boxed: the notes verb answers approvals, and the call it runs goes through the service again.
    Box::pin(async move {
        let failed = |text: String| ApprovedRunReply {
            text,
            is_error: true,
            job: None,
            share_link: None,
        };
        // The answer and any "Always allow" rule are saved now. The call may take minutes: the app
        // shows both while it runs.
        svc.emit_event(json!({
            "type": "approval_running", "projectId": entry.project_id, "id": entry.id,
        }));
        let verb = match ToolVerb::from_str(&entry.verb) {
            Ok(verb) => verb,
            Err(err) => return failed(err.to_string()),
        };
        let mut caller = CallerContext::for_channel("approved");
        caller.project_id = entry.project_id.clone();
        caller.client = entry.client.clone();
        // The one that asked did this, not one more agent.
        caller.session_id = entry
            .agent
            .as_ref()
            .and_then(|agent| agent["session"].as_str().map(str::to_string));
        caller.approved = Some(Approved {
            id: entry.id.clone(),
            kinds: entry.all_kinds(),
            targets: entry.targets.clone().unwrap_or_default(),
            rev: entry.rev,
            by_auto: entry.via.as_deref() == Some(kino_store::VIA_AUTO),
        });
        match svc
            .call(verb, entry.input.unwrap_or_else(|| json!({})), caller)
            .await
        {
            Ok(reply) => ApprovedRunReply {
                // A share link's URL stays in memory for the app (dashboard_state take_share_link).
                share_link: reply
                    .data
                    .get("url")
                    .and_then(Value::as_str)
                    .filter(|_| reply.ok)
                    .map(|url| ShareLinkPayload {
                        url: url.to_string(),
                        desktop_url: None,
                    }),
                text: reply.text,
                is_error: !reply.ok,
                job: reply.data["job"]["id"]
                    .as_str()
                    .or_else(|| reply.data["job"].as_str())
                    .map(str::to_string),
            },
            Err(err) => failed(err.to_string()),
        }
    })
}
