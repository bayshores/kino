//! The switch between Ask and Auto (`kino_schema::ApprovalMode`), made by the person in kino. Turning
//! Auto on also lets go on what already waits in the project they look at: its checkpoint and the
//! approvals Auto mode covers. Other projects keep waiting until their agent asks again.

use kino_schema::{ApprovalMode, ApprovalPolicy};
use kino_store::{ApprovalAnswer, ApprovalRecord, StoreError, VIA_AUTO};
use serde_json::json;

use crate::AgentService;
use crate::types::AgentError;

/// What turning Auto on let go on.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Released {
    /// The checkpoint that waited ("C3").
    pub stop: Option<String>,
    /// The approvals, each with the result of the call it ran.
    pub approvals: Vec<ApprovalRecord>,
}

/// Saves the mode the person picked. With Auto and a project, then lets go on what waits in that
/// project and Auto mode covers. The mode is saved before anything runs; the returned future ends
/// when the released calls have answered (an export only starts its job).
pub async fn set_approval_mode(
    svc: &AgentService,
    mode: ApprovalMode,
    project_id: Option<&str>,
) -> Result<Released, AgentError> {
    let dashboard = svc.dashboard_state();
    if dashboard.settings().approval_mode != mode {
        dashboard
            .change_settings(|settings| settings.approval_mode = mode)
            .await?;
    }
    match project_id.filter(|_| mode == ApprovalMode::Auto) {
        Some(project_id) => release_waiting(svc, project_id).await,
        None => Ok(Released::default()),
    }
}

/// Lets go on what waits in the project and Auto mode covers now; nothing while the mode is Ask.
pub async fn release_waiting(svc: &AgentService, project_id: &str) -> Result<Released, AgentError> {
    let dashboard = svc.dashboard_state();
    let mut released = Released::default();
    if dashboard.settings().approval_mode != ApprovalMode::Auto {
        return Ok(released);
    }
    released.stop = release_stop(svc, project_id).await?;
    // A held project or a stop that still waits refuses every call: its approvals keep waiting.
    let state = svc.agent_state().read(project_id).await?;
    if dashboard.hold().on || crate::stops::waiting_stop(&state).is_some() {
        return Ok(released);
    }
    released.approvals = release_approvals(svc, project_id).await?;
    Ok(released)
}

/// Lets the waiting checkpoint go on when Auto mode covers it, and returns its id.
async fn release_stop(svc: &AgentService, project_id: &str) -> Result<Option<String>, AgentError> {
    let state = svc.agent_state().read(project_id).await?;
    if crate::stops::waiting_stop(&state).is_none() {
        return Ok(None);
    }
    let Some(entry) = svc.store().get_project_readonly(project_id).await? else {
        return Ok(None);
    };
    let settings = svc.dashboard_state().settings();
    let work = crate::stops::work_print(&entry.document);
    let (doc, rev) = (Some(entry.document.as_ref()), entry.revision);
    let settled = svc
        .agent_state()
        .update(project_id, |state| {
            crate::stops::settle_waiting(state, &settings, doc, rev, Some(&work))
        })
        .await?;
    let allowed = settled.filter(|round| round["status"] == "allowed");
    let Some(id) = allowed.and_then(|round| round["id"].as_str().map(str::to_string)) else {
        return Ok(None);
    };
    svc.emit_event(json!({
        "type": "stop_answered", "projectId": project_id, "id": id, "approved": true, "by": VIA_AUTO,
    }));
    Ok(Some(id))
}

/// Allows and runs each waiting approval of the project whose every kind may go on now. An error
/// means the answer could not be saved: that approval still waits.
async fn release_approvals(
    svc: &AgentService,
    project_id: &str,
) -> Result<Vec<ApprovalRecord>, AgentError> {
    let dashboard = svc.dashboard_state();
    let settings = dashboard.settings();
    let covered = |entry: &ApprovalRecord| {
        let kinds = entry.all_kinds();
        entry.status == "pending"
            && (kinds.iter()).all(|kind| settings.policy_for(kind) == ApprovalPolicy::Allow)
            && kinds.iter().any(|kind| settings.allowed_by_auto(kind))
    };
    let mut released = Vec::new();
    for waiting in dashboard.approvals(Some(project_id)) {
        if !covered(&waiting) {
            continue;
        }
        let answer = ApprovalAnswer {
            decision: "allow".to_string(),
            always: false,
            note: String::new(),
            via: VIA_AUTO.to_string(),
            words: String::new(),
        };
        let run = |entry| crate::approvals::run_approved(svc, entry);
        let allowed = match dashboard.answer_approval(&waiting.id, answer, run).await {
            Ok(allowed) => allowed,
            // Refused when it was answered, or the mode changed back, a moment ago: it is left as
            // is.
            Err(StoreError::Coded { status, .. }) if status < 500 => continue,
            Err(error) => return Err(error.into()),
        };
        crate::approvals::tell_agent(svc, &allowed).await;
        let event = json!({
            "type": "approval_allowed", "projectId": project_id, "approval": allowed,
        });
        crate::notes::emit_project_event(svc, project_id, event).await;
        released.push(allowed);
    }
    Ok(released)
}
