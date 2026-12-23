//! One project for its owner or a share link: the document, its history and edits
//! (`/api/projects/{id}`, `/history`, `/ops`).

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::HeaderMap;
use kino_ops::{OperationContext, apply_operations};
use kino_schema::parse_document_value;
use kino_store::{ApplyOperationsInput, UpdateProjectOptions};
use serde::Deserialize;
use serde_json::{Value, json};

use super::ShareQuery;
use crate::ServerState;
use crate::auth::{ApiError, authorize_request, require_edit, require_project};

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

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct PutProjectPayload {
    document: Value,
    revision: u64,
    actor: Option<String>,
}

pub(super) async fn put_project_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<ShareQuery>,
    AxumPath(id): AxumPath<String>,
    Json(payload): Json<PutProjectPayload>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, q.share.as_deref(), &state).await?;
    require_project(&access, &id)?;
    require_edit(&access)?;

    let doc =
        parse_document_value(payload.document).map_err(|e| ApiError::bad_request(e.to_string()))?;
    let updated = state
        .service
        .store()
        .update_project(
            &id,
            doc,
            payload.revision,
            UpdateProjectOptions::with_ops_merge(),
        )
        .await?;

    state
        .ws
        .broadcast_project(
            &id,
            &json!({
                "type": "document",
                "projectId": id,
                "revision": updated.entry.revision,
                "document": updated.entry.document,
                "actor": payload.actor,
            }),
            None,
        )
        .await;
    state.sse.publish(
        json!({
            "type": "document",
            "projectId": id,
            "rev": updated.entry.revision,
            "actor": payload.actor,
        }),
        true,
    );

    Ok(Json(json!({
        "document": updated.entry.document,
        "revision": updated.entry.revision,
        "updatedAt": updated.entry.updated_at,
        "createdAt": updated.entry.created_at,
        "folderId": updated.entry.folder_id,
        "comments": updated.entry.comments,
        "merged": updated.merged,
        "conflicts": updated.conflicts,
    })))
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

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct ProjectOpsPayload {
    revision: Option<u64>,
    operations: Vec<Value>,
    request_id: Option<String>,
    actor: Option<String>,
}

pub(super) async fn project_ops_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<ShareQuery>,
    AxumPath(id): AxumPath<String>,
    Json(payload): Json<ProjectOpsPayload>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, q.share.as_deref(), &state).await?;
    require_project(&access, &id)?;
    require_edit(&access)?;

    let current = state
        .service
        .store()
        .get_project(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("This project could not be found."))?;
    let expected_rev = payload.revision.unwrap_or(current.revision);
    let ops_val = Value::Array(payload.operations.clone());
    let scope = format!("project:{id}");
    let input = ApplyOperationsInput {
        revision: expected_rev,
        operations: ops_val,
        request_id: payload.request_id,
        scope,
    };

    let ops_vec = payload.operations;
    let mut sound_levels = HashMap::new();
    kino_agent::program_music::measure_followed_sounds(
        &state.service,
        &current.document,
        &ops_vec,
        &mut sound_levels,
    )
    .await
    .map_err(ApiError::bad_request)?;
    let updated = state
        .service
        .store()
        .apply_project_operations(&id, input, move |doc, _| {
            let ctx = OperationContext {
                sound_levels,
                ..OperationContext::default()
            };
            let applied = apply_operations(doc, &ops_vec, &ctx)?;
            Ok(applied.document)
        })
        .await?;

    state
        .ws
        .broadcast_project(
            &id,
            &json!({
                "type": "document",
                "projectId": id,
                "revision": updated.entry.revision,
                "document": updated.entry.document,
                "actor": payload.actor,
            }),
            None,
        )
        .await;
    state.sse.publish(
        json!({
            "type": "document",
            "projectId": id,
            "rev": updated.entry.revision,
            "actor": payload.actor,
        }),
        true,
    );

    Ok(Json(json!({
        "document": updated.entry.document,
        "revision": updated.entry.revision,
        "updatedAt": updated.entry.updated_at,
        "rebased": updated.rebased,
        "replayed": updated.metadata.get("replayed").cloned().unwrap_or(Value::Bool(false)),
        "comments": updated.entry.comments,
    })))
}
