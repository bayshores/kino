//! Comments on a project, for its owner or a share link (`/api/projects/{id}/comments`).

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use kino_store::{
    Access, CommentActor, CommentPatch, NewCommentInput, comment_inbox_line, comment_key_hash,
    public_comments,
};
use serde::Deserialize;
use serde_json::{Value, json};

use super::ShareQuery;
use crate::ServerState;
use crate::auth::{
    ApiError, HEADER_COMMENT_KEY, authorize_request, require_comment, require_project,
};

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct AddCommentPayload {
    text: String,
    author: Option<String>,
    mentions: Option<Vec<String>>,
    parent_id: Option<String>,
    x: Option<f64>,
    y: Option<f64>,
    scene_id: Option<String>,
    time: Option<f64>,
    time_end: Option<f64>,
    layer_id: Option<String>,
    author_id: Option<String>,
}

fn parse_comment_actor(headers: &HeaderMap, access: &Access) -> Result<CommentActor, ApiError> {
    let raw_key = headers
        .get(HEADER_COMMENT_KEY)
        .and_then(|v| v.to_str().ok());
    let key_hash = comment_key_hash(raw_key)?;
    Ok(CommentActor::with_key_hash(access.role, key_hash))
}

pub(super) async fn list_project_comments_handler(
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
    Ok(Json(
        json!({ "comments": public_comments(&entry.comments) }),
    ))
}

pub(super) async fn add_project_comment_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<ShareQuery>,
    AxumPath(id): AxumPath<String>,
    Json(payload): Json<AddCommentPayload>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, q.share.as_deref(), &state).await?;
    require_project(&access, &id)?;
    require_comment(&access)?;
    let created = create_comment_and_broadcast(&state, &id, &headers, &access, payload).await?;
    Ok((StatusCode::CREATED, Json(created)).into_response())
}

pub(super) async fn create_comment_and_broadcast(
    state: &ServerState,
    project_id: &str,
    headers: &HeaderMap,
    access: &Access,
    payload: AddCommentPayload,
) -> Result<Value, ApiError> {
    let actor = parse_comment_actor(headers, access)?;
    let input = NewCommentInput {
        text: payload.text,
        author: payload.author,
        mentions: payload.mentions,
        parent_id: payload.parent_id,
        x: payload.x,
        y: payload.y,
        scene_id: payload.scene_id,
        time: payload.time,
        time_end: payload.time_end,
        layer_id: payload.layer_id,
        author_id: payload.author_id,
    };
    let created = state
        .service
        .store()
        .add_comment(project_id, &input, &actor)
        .await?;

    if let Ok(Some(entry)) = state.service.store().get_project(project_id).await {
        let inbox_text = comment_inbox_line(&created, &entry.document, &entry.comments);
        let comment_id = created.id.clone();
        let thread_id = created
            .parent_id
            .clone()
            .unwrap_or_else(|| created.id.clone());
        let _ = state
            .service
            .agent_state()
            .update(project_id, |st| {
                kino_agent::nobody::person_is_here(st);
                st.inbox.push(json!({
                    "kind": "comment",
                    "commentId": comment_id,
                    "threadId": thread_id,
                    "text": inbox_text,
                }));
            })
            .await;
        state
            .ws
            .broadcast_comments(project_id, &entry.comments)
            .await;
        state.sse.publish(
            json!({
                "type": "comments",
                "projectId": project_id,
                "comments": public_comments(&entry.comments),
            }),
            true,
        );
    }

    serde_json::to_value(created).map_err(|e| ApiError::internal(e.to_string()))
}

pub(super) async fn update_project_comment_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<ShareQuery>,
    AxumPath((id, comment_id)): AxumPath<(String, String)>,
    Json(raw): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, q.share.as_deref(), &state).await?;
    require_project(&access, &id)?;
    require_comment(&access)?;
    let actor = parse_comment_actor(&headers, &access)?;
    let Some(obj) = raw.as_object() else {
        return Err(ApiError::bad_request(
            "Comment update must be a JSON object.",
        ));
    };
    let patch = CommentPatch {
        text: obj.get("text").and_then(Value::as_str).map(str::to_string),
        mentions: obj.get("mentions").and_then(|v| {
            v.as_array().map(|arr| {
                arr.iter()
                    .filter_map(|i| i.as_str().map(str::to_string))
                    .collect()
            })
        }),
        resolved: obj.get("resolved").and_then(Value::as_bool),
        x: obj.get("x").map(Value::as_f64),
        y: obj.get("y").map(Value::as_f64),
        scene_id: obj.get("sceneId").map(|v| v.as_str().map(str::to_string)),
        time: obj.get("time").map(Value::as_f64),
        time_end: obj.get("timeEnd").map(Value::as_f64),
        layer_id: obj.get("layerId").map(|v| v.as_str().map(str::to_string)),
    };
    let updated = state
        .service
        .store()
        .update_comment(&id, &comment_id, &patch, &actor)
        .await?;
    if let Ok(Some(entry)) = state.service.store().get_project(&id).await {
        state.ws.broadcast_comments(&id, &entry.comments).await;
    }
    Ok(Json(
        serde_json::to_value(updated).map_err(|e| ApiError::internal(e.to_string()))?,
    ))
}

pub(super) async fn delete_project_comment_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<ShareQuery>,
    AxumPath((id, comment_id)): AxumPath<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, q.share.as_deref(), &state).await?;
    require_project(&access, &id)?;
    require_comment(&access)?;
    let actor = parse_comment_actor(&headers, &access)?;
    let deleted = state
        .service
        .store()
        .delete_comment(&id, &comment_id, &actor)
        .await?;
    if let Ok(Some(entry)) = state.service.store().get_project(&id).await {
        state.ws.broadcast_comments(&id, &entry.comments).await;
    }
    Ok(Json(json!({ "deleted": deleted })))
}
