//! What `kino watch` reads: a snapshot of the workspace and the live event stream
//! (`/api/dashboard/snapshot`, `/api/dashboard/stream`).

use std::sync::Arc;

use axum::Json;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, header};
use axum::response::IntoResponse;
use chrono::Utc;
use kino_store::public_comments;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ServerState;
use crate::auth::{
    ApiError, authorize_request, from_app_window, require_owner, sanitize_json_secrets,
};
use crate::sse::StreamQuery;

#[derive(Debug, Default, Deserialize)]
pub(super) struct DashboardProjectQuery {
    project: Option<String>,
}

pub(super) async fn dashboard_snapshot_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<DashboardProjectQuery>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    if from_app_window(&headers) {
        state.service.app_seen(0);
    }

    let projects = state.service.store().list_projects().await?;
    let current = state.service.current_project().read();
    let chosen = [
        q.project.as_deref(),
        current.as_deref(),
        projects.first().map(|p| p.id.as_str()),
    ]
    .into_iter()
    .flatten()
    .find(|id| projects.iter().any(|p| p.id == *id))
    .map(str::to_string);

    let record = match chosen.as_deref() {
        Some(pid) => state.service.store().get_project(pid).await?,
        None => None,
    };
    let agent = match chosen.as_deref() {
        Some(pid) => {
            let st = state.service.agent_state().read(pid).await?;
            Some(json!({
                "plan": st.plan,
                "notes": st.notes,
                "turns": st.turns,
                "codes": st.codes.by_id,
                "brief": st.brief,
                "stops": st.stops,
                "stopped": st.stopped,
            }))
        }
        None => None,
    };
    let events = match chosen.as_deref() {
        Some(pid) => state.service.agent_state().events(pid, 200).await?,
        None => Vec::new(),
    };
    let renders: Vec<Value> = state
        .service
        .render_jobs()
        .read()
        .await
        .values()
        .cloned()
        .collect();

    let dash = state.service.dashboard_state();
    let snapshot = json!({
        "boot": state.sse.boot_id(),
        "seq": state.sse.seq(),
        "now": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "projects": projects,
        "current": current,
        "projectId": chosen,
        "record": record.as_ref().map(|r| json!({
            "revision": r.revision,
            "document": r.document,
            "updatedAt": r.updated_at,
        })),
        "comments": record.as_ref().map(|r| public_comments(&r.comments)).unwrap_or_default(),
        "agent": agent,
        "events": events,
        "approvals": dash.approvals(None),
        "hold": dash.hold(),
        "settings": dash.settings(),
        "renders": renders,
        "activeAppStreams": state.sse.active_app_streams(),
    });
    Ok(Json(sanitize_json_secrets(snapshot)))
}

pub(super) async fn dashboard_stream_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<StreamQuery>,
) -> Result<impl IntoResponse, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let sse = state
        .sse
        .subscribe_response(&headers, q, Arc::clone(&state.service));
    Ok((
        [
            (header::CACHE_CONTROL, "no-store"),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff"),
            (header::HeaderName::from_static("x-accel-buffering"), "no"),
        ],
        sse,
    ))
}
