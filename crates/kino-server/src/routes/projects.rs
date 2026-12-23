//! One project, to read, for its owner or a share link: the document and its history
//! (`/api/projects/{id}`, `/history`).

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use serde::Deserialize;
use serde_json::{Value, json};

use super::ShareQuery;
use crate::ServerState;
use crate::auth::{ApiError, authorize_request, require_project};

pub(super) async fn get_project_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<ShareQuery>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, q.share.as_deref(), &state).await?;
    require_project(&access, &id)?;
    let entry = state
        .service
        .store()
        .get_project(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("This project could not be found."))?;
    let mut body = serde_json::to_value(&entry).map_err(|e| ApiError::internal(e.to_string()))?;
    if let Some(map) = body.as_object_mut() {
        map.insert("access".to_string(), json!(access));
    }
    Ok(Json(body))
}

#[derive(Debug, Default, Deserialize)]
pub(super) struct HistoryQuery {
    share: Option<String>,
    revision: Option<u64>,
}

pub(super) async fn project_history_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<HistoryQuery>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, q.share.as_deref(), &state).await?;
    require_project(&access, &id)?;
    let entry = state
        .service
        .store()
        .get_project(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("This project could not be found."))?;
    let snapshot = if let Some(rev) = q.revision {
        state.service.store().get_project_revision(&id, rev).await?
    } else {
        None
    };
    let agent_state = state.service.agent_state().read(&id).await?;
    Ok(Json(json!({
        "projectId": id,
        "currentRevision": entry.revision,
        "revision": entry.revision,
        "turns": agent_state.turns,
        "snapshot": snapshot,
    })))
}
