//! Full `/api/*`, `/api/dashboard/*`, `/api/share/*`, `/api/stage-themes/*`,
//! `/collaboration` WebSocket, and `/s/*` Share Viewer router.

use std::collections::{BTreeSet, HashMap};
use std::fs;
use std::path::{Path, PathBuf};
use std::str::FromStr;
use std::sync::Arc;

use axum::body::{Body, Bytes};
use axum::extract::{Path as AxumPath, Query, Request, State, WebSocketUpgrade};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{delete, get, patch, post};
use axum::{Json, Router};
use chrono::Utc;
use kino_agent::media_import::{extension_for_mime, import_media_file, mime_for_file_name};
use kino_agent::stage_media::StageMedia;
use kino_agent::{CallerContext, ToolVerb};
use kino_ops::{OperationContext, apply_operations};
use kino_render_gpu::RenderFrameOptions;
use kino_schema::{
    Document, MAX_UPLOAD_BYTES, PieceCanvas, PieceKind, create_document, load_settings,
    parse_document_value,
};
use kino_store::{
    Access, AccessRole, ApplyOperationsInput, ApprovalAnswer, CommentActor, CommentPatch,
    MediaRecord, NewCommentInput, SavePieceInput, UpdateProjectOptions, comment_inbox_line,
    comment_key_hash, is_valid_media_id, percent_decode_component, percent_encode_component,
    public_comments,
};
use serde::Deserialize;
use serde_json::{Value, json};
use uuid::Uuid;

use crate::ServerState;
use crate::auth::{
    ApiError, HEADER_AGENT, HEADER_CLIENT, HEADER_COMMENT_KEY, HEADER_SESSION, OWNER_COOKIE_NAME,
    authorize_request, authorize_share_token, check_origin, from_app_window,
    is_same_origin_browser, require_comment, require_edit, require_owner, require_project,
    require_review_key, sanitize_json_secrets,
};
use crate::sse::StreamQuery;
use crate::stage_themes::{
    ServeFileOptions, delete_stage_theme_handler, get_stage_theme_asset_handler,
    install_stage_theme_handler, install_stage_theme_pack_handler,
    list_stage_theme_registry_handler, list_stage_themes_handler, serve_regular_file,
};
use crate::viewer::{share_viewer_asset, share_viewer_page};
use crate::ws::is_safe_id;

/// Total number of mounted routes (used in diagnostics and tests).
pub const ROUTE_COUNT: usize = 52;

/// Build the full Axum 0.8 router with origin checks, auth guards, SSE, WS,
/// Stage Themes, REST endpoints, and embedded Share Viewer.
pub fn build_api_router(state: ServerState) -> Router {
    let api_router = Router::new()
        // Health, bootstrap, access, session, settings
        .route("/api/health", get(health_handler))
        .route("/api/ready", get(ready_handler))
        .route("/api/access", get(access_handler))
        .route("/api/session", post(session_handler))
        .route(
            "/api/settings",
            get(get_settings_handler)
                .patch(patch_settings_handler)
                .put(patch_settings_handler),
        )
        // Projects, history, ops, comments, folders, trash
        .route(
            "/api/projects",
            get(list_projects_handler).post(create_project_handler),
        )
        .route("/api/trash", get(list_trash_handler))
        .route("/api/folders", post(create_folder_handler))
        .route(
            "/api/folders/{id}",
            patch(rename_folder_handler).delete(delete_folder_handler),
        )
        .route(
            "/api/projects/{id}",
            get(get_project_handler)
                .put(put_project_handler)
                .patch(patch_project_handler)
                .delete(delete_project_handler),
        )
        .route("/api/projects/{id}/restore", post(restore_project_handler))
        .route(
            "/api/projects/{id}/duplicate",
            post(duplicate_project_handler),
        )
        .route(
            "/api/projects/{id}/permanent",
            delete(permanent_delete_project_handler),
        )
        .route("/api/projects/{id}/history", get(project_history_handler))
        .route("/api/projects/{id}/ops", post(project_ops_handler))
        .route("/api/projects/{id}/operations", post(project_ops_handler))
        .route(
            "/api/projects/{id}/comments",
            get(list_project_comments_handler).post(add_project_comment_handler),
        )
        .route(
            "/api/projects/{id}/comments/{comment_id}",
            patch(update_project_comment_handler).delete(delete_project_comment_handler),
        )
        // Project shares
        .route(
            "/api/projects/{id}/shares",
            get(list_shares_handler).post(create_share_handler),
        )
        .route(
            "/api/projects/{id}/shares/{grant_id}",
            delete(revoke_share_handler),
        )
        // Share-link endpoints (tokenized + header)
        .route("/api/shared-project", get(shared_project_handler))
        .route("/api/share/{token}", get(get_share_handler))
        .route("/api/share/{token}/frame", get(share_frame_handler))
        .route(
            "/api/share/{token}/comments",
            get(list_share_comments_handler).post(add_share_comment_handler),
        )
        // Agent verb bridge
        .route("/api/agent/{verb}", post(agent_verb_handler))
        // Media & pieces
        .route(
            "/api/media",
            get(list_media_handler).post(upload_media_handler),
        )
        .route(
            "/api/media/{id}",
            get(media_file_handler).head(media_file_handler),
        )
        .route(
            "/api/media/{id}/file",
            get(media_file_handler).head(media_file_handler),
        )
        .route("/api/media/{id}/metadata", get(media_metadata_handler))
        .route(
            "/api/pieces",
            get(list_pieces_handler).post(create_piece_handler),
        )
        .route(
            "/api/pieces/{id}",
            get(get_piece_handler)
                .patch(rename_piece_handler)
                .delete(delete_piece_handler),
        )
        // Dashboard state, stream, actions, notes, chat, review-key, renders, looks
        .route("/api/dashboard/state", get(dashboard_state_handler))
        .route("/api/dashboard/snapshot", get(dashboard_state_handler))
        .route("/api/dashboard/stream", get(dashboard_stream_handler))
        .route("/api/dashboard/review-key", post(review_key_handler))
        .route("/api/dashboard/action", post(dashboard_action_handler))
        .route("/api/dashboard/hold", post(dashboard_hold_handler))
        .route(
            "/api/dashboard/approvals/{id}",
            post(dashboard_approval_handler),
        )
        .route(
            "/api/dashboard/settings",
            get(get_settings_handler).put(dashboard_put_settings_handler),
        )
        .route(
            "/api/dashboard/notes",
            get(dashboard_get_notes_handler).post(dashboard_post_notes_handler),
        )
        .route(
            "/api/dashboard/chat",
            get(dashboard_get_chat_handler).post(dashboard_post_chat_handler),
        )
        .route(
            "/api/dashboard/frame",
            get(dashboard_frame_handler).head(dashboard_frame_handler),
        )
        .route("/api/dashboard/attention", get(attention_handler))
        .route(
            "/api/dashboard/attention/picture",
            get(attention_picture_handler),
        )
        .route(
            "/api/dashboard/renders/{job_id}/file",
            get(dashboard_render_file_handler).head(dashboard_render_file_handler),
        )
        .route(
            "/api/dashboard/seen/{project_id}/{file}",
            get(dashboard_seen_file_handler).head(dashboard_seen_file_handler),
        )
        // Stage Themes
        .route("/api/stage-themes", get(list_stage_themes_handler))
        .route(
            "/api/stage-themes/registry",
            get(list_stage_theme_registry_handler),
        )
        .route(
            "/api/stage-themes/install",
            post(install_stage_theme_handler),
        )
        .route(
            "/api/stage-themes/install-folder",
            post(install_stage_theme_handler),
        )
        .route(
            "/api/stage-themes/install-pack",
            post(install_stage_theme_pack_handler),
        )
        .route("/api/stage-themes/{id}", delete(delete_stage_theme_handler))
        .route(
            "/api/stage-themes/{id}/{file}",
            get(get_stage_theme_asset_handler).head(get_stage_theme_asset_handler),
        )
        // Collaboration WebSocket
        .route("/collaboration", get(collaboration_ws_handler))
        .layer(middleware::from_fn_with_state(
            state.clone(),
            origin_guard_middleware,
        ));

    // Embedded Share Viewer (GET HTML/CSS/JS; no cross-origin JSON API restrictions needed on page load)
    let viewer_router = Router::new()
        .route("/s/{token}", get(share_viewer_page))
        .route("/s-assets/{file}", get(share_viewer_asset));

    api_router.merge(viewer_router).with_state(state)
}

async fn origin_guard_middleware(
    State(state): State<ServerState>,
    req: Request,
    next: Next,
) -> Result<Response, ApiError> {
    check_origin(
        req.headers(),
        state.config.bind_addr,
        state.config.cors_origin.as_deref(),
    )?;
    Ok(next.run(req).await)
}

#[derive(Debug, Default, Deserialize)]
struct ShareQuery {
    share: Option<String>,
}

// ============================================================================
// Health, Bootstrap, Access, Session, Settings
// ============================================================================

async fn health_handler() -> Json<Value> {
    Json(json!({
        "ok": true,
        "ready": true,
        "version": env!("CARGO_PKG_VERSION"),
        "storage": "persistent",
        "rendering": "gpu",
    }))
}

async fn ready_handler(State(state): State<ServerState>) -> Result<Json<Value>, ApiError> {
    let projects = state.service.store().list_projects().await?.len();
    Ok(Json(json!({
        "ok": true,
        "ready": true,
        "boot": state.sse.boot_id(),
        "seq": state.sse.seq(),
        "projects": projects,
    })))
}

async fn access_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<ShareQuery>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, q.share.as_deref(), &state).await?;
    Ok(Json(json!({ "access": access })))
}

async fn session_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let cookie_id = state.owner_sessions.mint();
    let secure = state
        .config
        .cors_origin
        .as_deref()
        .is_some_and(|o| o.starts_with("https:"));
    let cookie_val = format!(
        "{OWNER_COOKIE_NAME}={cookie_id}; HttpOnly; SameSite=Strict; Path=/{}",
        if secure { "; Secure" } else { "" }
    );
    let mut resp = Json(json!({ "access": access })).into_response();
    if let Ok(val) = HeaderValue::from_str(&cookie_val) {
        resp.headers_mut().insert(header::SET_COOKIE, val);
    }
    Ok(resp)
}

async fn get_settings_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let settings = state.service.dashboard_state().settings();
    Ok(Json(json!({ "settings": settings })))
}

async fn patch_settings_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(patch): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    // Agents hold the owner's token too: only a dashboard window (review key) changes the rules.
    let may_change_rules = require_review_key(&headers, &state).is_ok();
    apply_settings_update(&state, patch, may_change_rules).await
}

async fn dashboard_put_settings_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(patch): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    require_review_key(&headers, &state)?;
    apply_settings_update(&state, patch, true).await
}

/// Saves a settings patch. Without `may_change_rules` it changes no approval, stop, mode or
/// limit (`DashboardSettings::same_rules`): those take the window's review key.
async fn apply_settings_update(
    state: &ServerState,
    patch: Value,
    may_change_rules: bool,
) -> Result<Json<Value>, ApiError> {
    if !patch.is_object() {
        return Err(ApiError::bad_request(
            "Settings patch must be a JSON object.",
        ));
    }
    let current = state.service.dashboard_state().settings();
    let mut merged =
        serde_json::to_value(&current).map_err(|e| ApiError::internal(e.to_string()))?;
    deep_merge_json(&mut merged, &patch);
    let (mut next_settings, dropped) = load_settings(&merged);
    if !dropped.is_empty() {
        return Err(ApiError::bad_request(format!(
            "Invalid settings update: {}",
            dropped.join("; ")
        )));
    }
    if !may_change_rules && !next_settings.same_rules(&current) {
        return Err(ApiError::forbidden(
            "Approvals, stops, the approval mode and limits are changed by the person in kino Settings (this needs the dashboard window's review key).",
        ));
    }
    let saved = state
        .service
        .dashboard_state()
        .change_settings(|settings| {
            if !may_change_rules {
                next_settings.take_rules_of(settings);
            }
            *settings = next_settings;
        })
        .await?;
    state
        .sse
        .publish(json!({ "type": "settings", "settings": &saved }), true);
    Ok(Json(json!({ "settings": saved })))
}

fn deep_merge_json(target: &mut Value, patch: &Value) {
    if let (Some(dst), Some(src)) = (target.as_object_mut(), patch.as_object()) {
        for (k, v) in src {
            if v.is_object()
                && let Some(existing) = dst.get_mut(k)
                && existing.is_object()
            {
                deep_merge_json(existing, v);
                continue;
            }
            dst.insert(k.clone(), v.clone());
        }
    }
}

// ============================================================================
// Projects, Folders, History, Operations, Comments
// ============================================================================

async fn list_projects_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let projects = state.service.store().list_projects().await?;
    let folders = state.service.store().list_folders().await?;
    Ok(Json(json!({
        "projects": projects,
        "folders": folders,
        "access": access,
    })))
}

async fn list_trash_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let projects = state.service.store().list_trashed_projects().await?;
    Ok(Json(json!({ "projects": projects })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreateProjectPayload {
    document: Option<Value>,
    name: Option<String>,
    folder_id: Option<String>,
}

async fn create_project_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(payload): Json<CreateProjectPayload>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let mut doc = match payload.document {
        Some(raw) => parse_document_value(raw).map_err(|e| ApiError::bad_request(e.to_string()))?,
        None => create_document(),
    };
    if let Some(name) = payload.name {
        let trimmed = name.trim();
        if !trimmed.is_empty() {
            doc.name = trimmed.to_string();
        }
    }
    let entry = state
        .service
        .store()
        .create_project(doc, payload.folder_id.as_deref())
        .await?;
    let projects = state.service.store().list_projects().await?;
    state
        .sse
        .publish(json!({ "type": "projects", "projects": projects }), true);
    let mut body = serde_json::to_value(&entry).map_err(|e| ApiError::internal(e.to_string()))?;
    if let Some(map) = body.as_object_mut() {
        map.insert("access".to_string(), json!(access));
    }
    Ok((StatusCode::CREATED, Json(body)).into_response())
}

async fn get_project_handler(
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
struct PutProjectPayload {
    document: Value,
    revision: u64,
    actor: Option<String>,
}

async fn put_project_handler(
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

async fn patch_project_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let Some(obj) = payload.as_object() else {
        return Err(ApiError::bad_request(
            "Supply either name to rename a file, or folderId to move it.",
        ));
    };
    if obj.len() != 1 || (!obj.contains_key("name") && !obj.contains_key("folderId")) {
        return Err(ApiError::bad_request(
            "Supply either name to rename a file, or folderId to move it.",
        ));
    }
    let entry = if let Some(name_val) = obj.get("name") {
        let name = name_val
            .as_str()
            .ok_or_else(|| ApiError::bad_request("name must be a string."))?;
        state.service.store().rename_project(&id, name).await?
    } else {
        let folder_id = match obj.get("folderId") {
            Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.as_str()),
            _ => return Err(ApiError::bad_request("folderId must be a string or null.")),
        };
        state.service.store().move_project(&id, folder_id).await?
    };
    Ok(Json(
        serde_json::to_value(entry).map_err(|e| ApiError::internal(e.to_string()))?,
    ))
}

async fn delete_project_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let entry = state.service.store().trash_project(&id).await?;
    state.ws.project_unavailable(&id, "trashed").await;
    state.sse.publish(
        json!({ "type": "lifecycle", "projectId": id, "state": "trashed" }),
        true,
    );
    Ok(Json(
        serde_json::to_value(entry).map_err(|e| ApiError::internal(e.to_string()))?,
    ))
}

async fn restore_project_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let entry = state.service.store().restore_project(&id).await?;
    state.sse.publish(
        json!({ "type": "lifecycle", "projectId": id, "state": "restored" }),
        true,
    );
    Ok(Json(
        serde_json::to_value(entry).map_err(|e| ApiError::internal(e.to_string()))?,
    ))
}

async fn duplicate_project_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let entry = state.service.store().duplicate_project(&id, None).await?;
    Ok((
        StatusCode::CREATED,
        Json(serde_json::to_value(entry).map_err(|e| ApiError::internal(e.to_string()))?),
    )
        .into_response())
}

#[derive(Debug, Default, Deserialize)]
struct PermanentDeletePayload {
    confirm: Option<String>,
}

async fn permanent_delete_project_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    body: Option<Json<PermanentDeletePayload>>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let existing = state
        .service
        .store()
        .get_project(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("This project could not be found."))?;
    if let Some(Json(p)) = body
        && let Some(confirm) = p.confirm
        && confirm != existing.document.name
        && confirm != id
    {
        return Err(ApiError::bad_request(
            "Confirmation does not match the project name.",
        ));
    }
    let (deleted_id, _) = state.service.delete_project_forever(&id).await?;
    state.ws.project_unavailable(&id, "deleted").await;
    state.sse.publish(
        json!({ "type": "lifecycle", "projectId": id, "state": "deleted" }),
        true,
    );
    Ok(Json(json!({ "deleted": true, "id": deleted_id })))
}

#[derive(Debug, Default, Deserialize)]
struct HistoryQuery {
    share: Option<String>,
    revision: Option<u64>,
}

async fn project_history_handler(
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
struct ProjectOpsPayload {
    revision: Option<u64>,
    operations: Vec<Value>,
    request_id: Option<String>,
    actor: Option<String>,
}

async fn project_ops_handler(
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

#[derive(Debug, Deserialize)]
struct FolderPayload {
    name: String,
}

async fn create_folder_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(payload): Json<FolderPayload>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let folder = state.service.store().create_folder(&payload.name).await?;
    Ok((StatusCode::CREATED, Json(json!({ "folder": folder }))).into_response())
}

async fn rename_folder_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(payload): Json<FolderPayload>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let folder = state
        .service
        .store()
        .rename_folder(&id, &payload.name)
        .await?;
    Ok(Json(json!({ "folder": folder })))
}

async fn delete_folder_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let result = state.service.store().delete_folder(&id).await?;
    Ok(Json(
        serde_json::to_value(result).map_err(|e| ApiError::internal(e.to_string()))?,
    ))
}

// ---- Comments ------------------------------------------------------------------------------

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AddCommentPayload {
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

async fn list_project_comments_handler(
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

async fn add_project_comment_handler(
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

async fn create_comment_and_broadcast(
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

async fn update_project_comment_handler(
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

async fn delete_project_comment_handler(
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

// ============================================================================
// Agent Verb Bridge (`/api/agent/{verb}`)
// ============================================================================

async fn agent_verb_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(verb_str): AxumPath<String>,
    body: Option<Json<Value>>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;

    let verb = ToolVerb::from_str(&verb_str)?;
    let mut input = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));

    let channel = headers
        .get("x-kino-channel")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        // This door is for agents: a header cannot make a call the app's own ("desktop"). `asked`
        // is the person's click in the question box, carried by kino's MCP server.
        .filter(|channel| matches!(*channel, "mcp" | "cli" | "http" | "asked"))
        .unwrap_or("http");
    let mut caller = CallerContext::for_channel(channel);
    caller.session_id = headers
        .get(HEADER_SESSION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    caller.client = headers
        .get(HEADER_CLIENT)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    caller.agent_id = headers
        .get(HEADER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    caller.agent_name = headers
        .get("x-kino-agent-name")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    caller.cwd = headers
        .get("x-kino-cwd")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    if let Some(obj) = input.as_object_mut() {
        if caller.client.is_none()
            && let Some(c) = obj
                .remove("client")
                .and_then(|v| v.as_str().map(str::to_string))
        {
            caller.client = Some(c);
        }
        if let Some(pid) = obj.get("project").and_then(Value::as_str) {
            caller.project_id = Some(pid.to_string());
        }
    }

    match state.service.call(verb, input, caller).await {
        Ok(resp) => Ok(Json(resp).into_response()),
        Err(err) => {
            let api_err = ApiError::from(err);
            Ok(api_err.into_response())
        }
    }
}

// ============================================================================
// Media & Pieces
// ============================================================================

async fn list_media_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<ShareQuery>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, q.share.as_deref(), &state).await?;
    let all = state.service.media().read_all_records()?;
    let allowed = allowed_media_ids(&state, &access).await?;
    let listed: Vec<MediaRecord> = match allowed {
        Some(set) => all.into_iter().filter(|m| set.contains(&m.id)).collect(),
        None => all,
    };
    Ok(Json(json!({ "media": listed })))
}

async fn allowed_media_ids(
    state: &ServerState,
    access: &Access,
) -> Result<Option<BTreeSet<String>>, ApiError> {
    let Some(ref project_id) = access.project_id else {
        return Ok(None);
    };
    let entry = state
        .service
        .store()
        .get_project_readonly(project_id)
        .await?;
    let doc = entry.as_ref().map(|e| e.document.as_ref());
    Ok(state.service.media().allowed_media(access, doc)?)
}

#[derive(Debug, Default, Deserialize)]
struct MediaUploadQuery {
    share: Option<String>,
    project: Option<String>,
}

async fn upload_media_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<MediaUploadQuery>,
    body: Bytes,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, q.share.as_deref(), &state).await?;
    require_edit(&access)?;

    if headers.contains_key(HEADER_AGENT) && state.service.dashboard_state().hold().on {
        return Err(ApiError::locked(
            "Agent writes are on hold in the dashboard.",
        ));
    }
    if body.is_empty() {
        return Err(ApiError::bad_request("Uploaded media file is empty."));
    }
    if body.len() > MAX_UPLOAD_BYTES {
        return Err(ApiError::payload_too_large(
            "Uploaded media exceeds maximum allowed size.",
        ));
    }

    let project_id = access.project_id.clone().or(q.project);
    if let Some(ref pid) = project_id {
        let project = state
            .service
            .store()
            .get_project(pid)
            .await?
            .ok_or_else(|| ApiError::not_found("Upload project was not found."))?;
        if project.trashed_at.is_some() {
            return Err(ApiError::gone(
                "Restore this file from Trash before uploading media.",
            ));
        }
    }

    let raw_ct = headers
        .get(header::CONTENT_TYPE)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .split(';')
        .next()
        .unwrap_or("")
        .trim()
        .to_ascii_lowercase();
    // The name as sent, percent-decoded (kept literal when it does not decode).
    let file_name = headers
        .get("x-file-name")
        .and_then(|v| v.to_str().ok())
        .filter(|name| !name.is_empty())
        .map(|name| percent_decode_component(name).unwrap_or_else(|| name.to_string()));
    // A browser sends a .glb, .stl, .obj, .riv or .cube with no type: its name's ending tells.
    let mime = match raw_ct.as_str() {
        "" | "application/octet-stream" => file_name
            .as_deref()
            .and_then(mime_for_file_name)
            .unwrap_or(&raw_ct),
        _ => &raw_ct,
    };
    let ext = extension_for_mime(mime).ok_or_else(|| {
        ApiError::bad_request(
            "This media type is not supported. Use an image, video, audio file, font, .cube LUT, .glb, .stl or .obj model or .riv file.",
        )
    })?;

    // The bytes wait in the private media folder until the import has read and copied them.
    let library = state.service.media();
    let arrived = tempfile::Builder::new()
        .prefix(".upload-")
        .suffix(&format!(".{ext}"))
        .tempfile_in(library.media_root())
        .map_err(|e| ApiError::internal(e.to_string()))?;
    fs::write(arrived.path(), &body).map_err(|e| ApiError::internal(e.to_string()))?;
    // A refused file (a .glb with Draco, a .riv of another format) answers the check's own words.
    let record = import_media_file(library, arrived.path(), file_name.as_deref(), project_id)
        .await
        .map_err(|error| match error {
            kino_agent::AgentError::InvalidInput(said) => ApiError::bad_request(said),
            other => ApiError::from(other),
        })?
        .record;
    Ok((StatusCode::CREATED, Json(record)).into_response())
}

async fn media_file_handler(
    State(state): State<ServerState>,
    method: Method,
    headers: HeaderMap,
    Query(q): Query<ShareQuery>,
    AxumPath(id): AxumPath<String>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, q.share.as_deref(), &state).await?;
    if !is_valid_media_id(&id) {
        return Err(ApiError::bad_request("Invalid media ID."));
    }
    if let Some(allowed) = allowed_media_ids(&state, &access).await?
        && !allowed.contains(&id)
    {
        return Err(ApiError::forbidden(
            "This link cannot access media from another file.",
        ));
    }

    let file_path = state.service.media().media_path(&id);
    let mime = state
        .service
        .media()
        .read_record(&id)?
        .and_then(|r| r.mime)
        .unwrap_or_else(|| {
            mime_guess::from_path(&file_path)
                .first_raw()
                .unwrap_or("application/octet-stream")
                .to_string()
        });

    let cache_control = if access.manage_shares {
        "private, max-age=300"
    } else {
        "no-store"
    };
    serve_regular_file(
        &headers,
        method == Method::HEAD,
        &file_path,
        ServeFileOptions {
            mime: &mime,
            cache_control,
            etag: None,
            csp: None,
            content_disposition: None,
        },
    )
}

async fn media_metadata_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<ShareQuery>,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, q.share.as_deref(), &state).await?;
    if !is_valid_media_id(&id) {
        return Err(ApiError::bad_request("Invalid media ID."));
    }
    if let Some(allowed) = allowed_media_ids(&state, &access).await?
        && !allowed.contains(&id)
    {
        return Err(ApiError::forbidden(
            "This link cannot access media from another file.",
        ));
    }
    let record = state
        .service
        .media()
        .read_record(&id)?
        .ok_or_else(|| ApiError::not_found("This media file is missing."))?;
    Ok(Json(
        serde_json::to_value(record).map_err(|e| ApiError::internal(e.to_string()))?,
    ))
}

// ---- Pieces --------------------------------------------------------------------------------

async fn list_pieces_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let pieces = state.service.pieces().list()?;
    Ok(Json(json!({ "pieces": pieces })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CreatePiecePayload {
    name: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    kind: Option<PieceKind>,
    envelope: Value,
    canvas: Option<PieceCanvas>,
    #[serde(default = "default_piece_length")]
    length: f64,
    #[serde(default)]
    layer_names: Vec<String>,
    #[serde(default)]
    layer_count: usize,
    #[serde(default)]
    replace: bool,
}

fn default_piece_length() -> f64 {
    3.0
}

async fn create_piece_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(payload): Json<CreatePiecePayload>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let saved = state.service.pieces().save(SavePieceInput {
        name: payload.name,
        description: payload.description,
        kind: payload.kind.unwrap_or(PieceKind::Layers),
        envelope: payload.envelope,
        canvas: payload.canvas.unwrap_or(PieceCanvas {
            width: 1920.0,
            height: 1080.0,
        }),
        length: payload.length,
        layer_names: payload.layer_names,
        layer_count: payload.layer_count,
        media: Vec::new(),
        replace: payload.replace,
    })?;
    Ok((StatusCode::CREATED, Json(json!({ "piece": saved }))).into_response())
}

async fn get_piece_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let piece = state.service.pieces().find(&id)?;
    Ok(Json(json!({ "piece": piece })))
}

#[derive(Debug, Deserialize)]
struct RenamePiecePayload {
    name: String,
}

async fn rename_piece_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(payload): Json<RenamePiecePayload>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let piece = state.service.pieces().rename(&id, &payload.name)?;
    Ok(Json(json!({ "piece": piece })))
}

async fn delete_piece_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let removed = state.service.pieces().delete(&id)?;
    Ok(Json(json!({ "removed": true, "piece": removed })))
}

// ============================================================================
// Shares & Public Share-Link Review Routes
// ============================================================================

async fn list_shares_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let _ = state
        .service
        .store()
        .get_project(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("This project could not be found."))?;
    let shares = state.service.shares().list(&id).await?;
    Ok(Json(json!({ "shares": shares })))
}

#[derive(Debug, Deserialize)]
struct CreateSharePayload {
    #[serde(default = "default_share_role")]
    role: AccessRole,
    #[serde(default)]
    label: String,
}

fn default_share_role() -> AccessRole {
    AccessRole::Comment
}

async fn create_share_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(id): AxumPath<String>,
    Json(payload): Json<CreateSharePayload>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let _ = state
        .service
        .store()
        .get_project(&id)
        .await?
        .ok_or_else(|| ApiError::not_found("This project could not be found."))?;
    let created = state
        .service
        .shares()
        .create(&id, payload.role, &payload.label)
        .await?;
    let viewer_path = format!("/s/{}", created.token);
    Ok((
        StatusCode::CREATED,
        Json(json!({
            "grant": created.grant,
            "token": created.token,
            "path": viewer_path,
        })),
    )
        .into_response())
}

async fn revoke_share_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath((id, grant_id)): AxumPath<(String, String)>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let revoked = state.service.shares().revoke(&id, &grant_id).await?;
    state.ws.revoke_grant(&id, &grant_id).await;
    Ok(Json(json!({ "grant": revoked })))
}

async fn shared_project_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<ShareQuery>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, q.share.as_deref(), &state).await?;
    let project_id = access
        .project_id
        .as_deref()
        .ok_or_else(|| ApiError::forbidden("Open a file capability link to use this endpoint."))?;
    let entry = state
        .service
        .store()
        .get_project(project_id)
        .await?
        .filter(|e| e.trashed_at.is_none())
        .ok_or_else(|| ApiError::forbidden("This shared file is unavailable."))?;
    let mut body = serde_json::to_value(&entry).map_err(|e| ApiError::internal(e.to_string()))?;
    if let Some(map) = body.as_object_mut() {
        map.insert("access".to_string(), json!(access));
    }
    Ok(Json(sanitize_json_secrets(body)))
}

async fn get_share_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(token): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let effective = headers
        .get(crate::auth::HEADER_SHARE)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or(&token);
    let access = authorize_share_token(effective, &state).await?;
    let project_id = access
        .project_id
        .as_deref()
        .ok_or_else(|| ApiError::forbidden("Invalid share grant."))?;
    let entry = state
        .service
        .store()
        .get_project(project_id)
        .await?
        .filter(|e| e.trashed_at.is_none())
        .ok_or_else(|| ApiError::forbidden("This shared file is unavailable."))?;

    let scenes: Vec<Value> = entry
        .document
        .scenes
        .iter()
        .map(|s| {
            json!({
                "id": s.id,
                "name": s.name,
                "width": s.width,
                "height": s.height,
                "duration": s.duration,
                "background": s.background,
            })
        })
        .collect();

    let payload = json!({
        "projectId": entry.document.id,
        "name": entry.document.name,
        "revision": entry.revision,
        "fps": entry.document.fps.map(|f| f.as_f64()).unwrap_or(30.0),
        "scenes": scenes,
        "comments": public_comments(&entry.comments),
        "access": access,
    });
    Ok(Json(sanitize_json_secrets(payload)))
}

#[derive(Debug, Default, Deserialize)]
struct FrameQuery {
    time: Option<f64>,
    scene: Option<String>,
    width: Option<u32>,
    project: Option<String>,
}

async fn share_frame_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(token): AxumPath<String>,
    Query(q): Query<FrameQuery>,
) -> Result<Response, ApiError> {
    let effective = headers
        .get(crate::auth::HEADER_SHARE)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or(&token);
    let access = authorize_share_token(effective, &state).await?;
    let project_id = access
        .project_id
        .as_deref()
        .ok_or_else(|| ApiError::forbidden("Invalid share grant."))?;
    let entry = state
        .service
        .store()
        .get_project_readonly(project_id)
        .await?
        .filter(|e| e.trashed_at.is_none())
        .ok_or_else(|| ApiError::forbidden("This shared file is unavailable."))?;

    render_frame_response(
        StageMedia::new(state.service.media()),
        entry.document,
        q,
        false,
    )
    .await
}

async fn list_share_comments_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(token): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let effective = headers
        .get(crate::auth::HEADER_SHARE)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or(&token);
    let access = authorize_share_token(effective, &state).await?;
    let project_id = access
        .project_id
        .as_deref()
        .ok_or_else(|| ApiError::forbidden("Invalid share grant."))?;
    let entry = state
        .service
        .store()
        .get_project(project_id)
        .await?
        .ok_or_else(|| ApiError::forbidden("This shared file is unavailable."))?;
    Ok(Json(sanitize_json_secrets(json!({
        "comments": public_comments(&entry.comments),
    }))))
}

async fn add_share_comment_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(token): AxumPath<String>,
    Json(payload): Json<AddCommentPayload>,
) -> Result<Response, ApiError> {
    let effective = headers
        .get(crate::auth::HEADER_SHARE)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or(&token);
    let access = authorize_share_token(effective, &state).await?;
    require_comment(&access)?;
    let project_id = access
        .project_id
        .clone()
        .ok_or_else(|| ApiError::forbidden("Invalid share grant."))?;
    let created =
        create_comment_and_broadcast(&state, &project_id, &headers, &access, payload).await?;
    Ok((StatusCode::CREATED, Json(sanitize_json_secrets(created))).into_response())
}

// ============================================================================
// Dashboard State, SSE Stream, Review Key, Actions, Notes, Chat, Renders, Looks
// ============================================================================

#[derive(Debug, Default, Deserialize)]
struct DashboardProjectQuery {
    project: Option<String>,
}

async fn dashboard_state_handler(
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

async fn dashboard_stream_handler(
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

async fn review_key_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    if !is_same_origin_browser(&headers) {
        return Err(ApiError::forbidden(
            "Review keys are given to the dashboard window only.",
        ));
    }
    let key = state.service.dashboard_state().mint_review_key();
    Ok(Json(json!({ "key": key })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct HoldPayload {
    on: bool,
    #[serde(default)]
    note: String,
}

async fn dashboard_hold_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(payload): Json<HoldPayload>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    require_review_key(&headers, &state)?;
    let (hold, released_projects) = state
        .service
        .dashboard_state()
        .set_hold(payload.on, &payload.note)
        .await?;
    for pid in released_projects {
        let _ = state
            .service
            .agent_state()
            .update(&pid, |st| {
                st.inbox.push(json!({
                    "kind": "hold",
                    "text": "hold released: agent writes work again",
                }));
            })
            .await;
    }
    state
        .sse
        .publish(json!({ "type": "hold", "hold": &hold }), true);
    Ok(Json(json!({ "hold": hold })))
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct AnswerApprovalPayload {
    decision: String,
    #[serde(default)]
    always: bool,
    #[serde(default)]
    note: String,
    #[serde(default = "default_dashboard_via")]
    via: String,
    #[serde(default)]
    words: String,
}

fn default_dashboard_via() -> String {
    "dashboard".to_string()
}

async fn dashboard_approval_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(approval_id): AxumPath<String>,
    Json(payload): Json<AnswerApprovalPayload>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    require_review_key(&headers, &state)?;
    let approval = answer_approval_inner(&state, &approval_id, payload).await?;
    Ok(Json(sanitize_json_secrets(json!({ "approval": approval }))))
}

async fn answer_approval_inner(
    state: &ServerState,
    approval_id: &str,
    payload: AnswerApprovalPayload,
) -> Result<kino_store::ApprovalRecord, ApiError> {
    let service = Arc::clone(&state.service);
    let asked = state.service.dashboard_state().get_approval(approval_id);
    if let Some(project_id) = asked.and_then(|approval| approval.project_id) {
        kino_agent::nobody::person_answered(&state.service, &project_id).await;
    }
    let approval = state
        .service
        .dashboard_state()
        .answer_approval(
            approval_id,
            ApprovalAnswer {
                decision: payload.decision,
                always: payload.always,
                note: payload.note,
                via: payload.via,
                words: payload.words,
            },
            move |entry| async move { kino_agent::approvals::run_approved(&service, entry).await },
        )
        .await?;

    state.sse.publish(
        json!({
            "type": "approval",
            "projectId": approval.project_id,
            "approval": &approval,
        }),
        true,
    );
    Ok(approval)
}

async fn dashboard_action_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(payload): Json<Value>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    require_review_key(&headers, &state)?;

    let action = payload
        .get("action")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::bad_request("Dashboard action requires an \"action\" field."))?;

    match action {
        "hold" => {
            let on = payload.get("on").and_then(Value::as_bool).unwrap_or(false);
            let note = payload.get("note").and_then(Value::as_str).unwrap_or("");
            let (hold, _) = state.service.dashboard_state().set_hold(on, note).await?;
            state
                .sse
                .publish(json!({ "type": "hold", "hold": &hold }), true);
            Ok(Json(json!({ "ok": true, "hold": hold })))
        }
        "approval" | "answer" => {
            let id = payload
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| ApiError::bad_request("Approval action requires \"id\"."))?;
            let decision = payload
                .get("decision")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let ans = AnswerApprovalPayload {
                decision,
                always: payload
                    .get("always")
                    .and_then(Value::as_bool)
                    .unwrap_or(false),
                note: payload
                    .get("note")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
                via: payload
                    .get("via")
                    .and_then(Value::as_str)
                    .unwrap_or("dashboard")
                    .to_string(),
                words: payload
                    .get("words")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string(),
            };
            let approval = answer_approval_inner(&state, id, ans).await?;
            Ok(Json(sanitize_json_secrets(
                json!({ "ok": true, "approval": approval }),
            )))
        }
        "act" => {
            let verb_str = payload
                .get("verb")
                .and_then(Value::as_str)
                .ok_or_else(|| ApiError::bad_request("act requires a \"verb\" field."))?;
            let verb = ToolVerb::from_str(verb_str)?;
            let input = payload.get("input").cloned().unwrap_or_else(|| json!({}));
            let mut caller = CallerContext::for_channel("dashboard");
            caller.allow_held = true;
            let reply = state.service.call(verb, input, caller).await?;
            Ok(Json(
                serde_json::to_value(reply).map_err(|e| ApiError::internal(e.to_string()))?,
            ))
        }
        "settings" => {
            let patch = payload
                .get("settings")
                .cloned()
                .unwrap_or_else(|| json!({}));
            apply_settings_update(&state, patch, true).await
        }
        other => Err(ApiError::bad_request(format!(
            "Unknown dashboard action \"{other}\"."
        ))),
    }
}

async fn resolve_dashboard_project(
    state: &ServerState,
    explicit: Option<&str>,
) -> Result<String, ApiError> {
    if let Some(pid) = explicit {
        if !is_safe_id(pid) {
            return Err(ApiError::bad_request("Invalid project ID."));
        }
        let exists = state
            .service
            .store()
            .get_project_readonly(pid)
            .await?
            .is_some();
        if !exists {
            return Err(ApiError::not_found("This project could not be found."));
        }
        return Ok(pid.to_string());
    }
    if let Some(cur) = state.service.current_project().read() {
        return Ok(cur);
    }
    let projects = state.service.store().list_projects().await?;
    projects
        .first()
        .map(|p| p.id.clone())
        .ok_or_else(|| ApiError::not_found("No project is open yet."))
}

async fn dashboard_get_notes_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<DashboardProjectQuery>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let project_id = resolve_dashboard_project(&state, q.project.as_deref()).await?;
    let st = state.service.agent_state().read(&project_id).await?;
    Ok(Json(sanitize_json_secrets(json!({
        "projectId": project_id,
        "notes": st.notes,
    }))))
}

#[derive(Debug, Deserialize)]
struct DashboardNotePayload {
    project: Option<String>,
    text: String,
    #[serde(default)]
    author: Option<String>,
}

async fn dashboard_post_notes_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(payload): Json<DashboardNotePayload>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    require_review_key(&headers, &state)?;
    let trimmed = payload.text.trim();
    if trimmed.is_empty() || trimmed.len() > 2000 {
        return Err(ApiError::bad_request(
            "Note text must be between 1 and 2000 characters.",
        ));
    }
    let project_id = resolve_dashboard_project(&state, payload.project.as_deref()).await?;
    let author = payload
        .author
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("you")
        .to_string();
    let note_text = trimmed.to_string();

    let created = state
        .service
        .agent_state()
        .update(&project_id, |st| {
            let id = format!("N{}", st.next_note);
            st.next_note += 1;
            let entry = json!({
                "id": id,
                "author": author,
                "text": note_text,
                "at": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            });
            st.notes.push(entry.clone());
            kino_agent::nobody::person_is_here(st);
            st.inbox.push(json!({
                "kind": "note",
                "noteId": id,
                "text": note_text,
            }));
            entry
        })
        .await?;

    state.sse.publish(
        json!({
            "type": "note",
            "projectId": project_id,
            "note": &created,
        }),
        true,
    );
    Ok((StatusCode::CREATED, Json(json!({ "note": created }))).into_response())
}

async fn dashboard_get_chat_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<DashboardProjectQuery>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let project_id = resolve_dashboard_project(&state, q.project.as_deref()).await?;
    let st = state.service.agent_state().read(&project_id).await?;
    let messages = st
        .extra
        .get("chat")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    Ok(Json(sanitize_json_secrets(json!({
        "projectId": project_id,
        "messages": messages,
    }))))
}

#[derive(Debug, Deserialize)]
struct DashboardChatPayload {
    project: Option<String>,
    text: String,
    #[serde(default)]
    app: Option<String>,
}

async fn dashboard_post_chat_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Json(payload): Json<DashboardChatPayload>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    require_review_key(&headers, &state)?;
    let trimmed = payload.text.trim();
    if trimmed.is_empty() || trimmed.len() > 8000 {
        return Err(ApiError::bad_request(
            "Chat message must be between 1 and 8000 characters.",
        ));
    }
    let project_id = resolve_dashboard_project(&state, payload.project.as_deref()).await?;
    let text = trimmed.to_string();
    let app = payload.app.clone();

    let message = state
        .service
        .agent_state()
        .update(&project_id, |st| {
            let entry = json!({
                "id": Uuid::new_v4().to_string(),
                "role": "user",
                "text": text,
                "app": app,
                "at": Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
            });
            let list = st
                .extra
                .entry("chat".to_string())
                .or_insert_with(|| Value::Array(Vec::new()));
            if let Some(arr) = list.as_array_mut() {
                arr.push(entry.clone());
                if arr.len() > 200 {
                    let drop_n = arr.len() - 200;
                    arr.drain(0..drop_n);
                }
            }
            kino_agent::nobody::person_is_here(st);
            st.inbox.push(json!({
                "kind": "chat",
                "text": text,
            }));
            entry
        })
        .await?;

    state.sse.publish(
        json!({
            "type": "chat",
            "projectId": project_id,
            "message": &message,
        }),
        true,
    );
    Ok((StatusCode::CREATED, Json(json!({ "message": message }))).into_response())
}

// ============================================================================
// Frame Rendering, Render Output Serving, and Look Output Serving
// ============================================================================

async fn dashboard_frame_handler(
    State(state): State<ServerState>,
    method: Method,
    headers: HeaderMap,
    Query(q): Query<FrameQuery>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let project_id = resolve_dashboard_project(&state, q.project.as_deref()).await?;
    let entry = state
        .service
        .store()
        .get_project_readonly(&project_id)
        .await?
        .ok_or_else(|| ApiError::not_found("This project could not be found."))?;
    render_frame_response(
        StageMedia::new(state.service.media()),
        entry.document,
        q,
        method == Method::HEAD,
    )
    .await
}

#[derive(Debug, Default, Deserialize)]
struct AttentionQuery {
    project: Option<String>,
    scene: Option<String>,
    id: Option<String>,
}

/// What waits for the person and every open warning (`attention.rs`).
async fn attention_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<AttentionQuery>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let project_id = resolve_dashboard_project(&state, q.project.as_deref()).await?;
    let now = kino_agent::attention::read(&state.service, &project_id, q.scene.as_deref()).await?;
    Ok(Json(sanitize_json_secrets(now)))
}

/// The frame of one warning with its spot marked.
async fn attention_picture_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<AttentionQuery>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    let project_id = resolve_dashboard_project(&state, q.project.as_deref()).await?;
    let id = q.id.unwrap_or_default();
    let shown = kino_agent::attention::picture(&state.service, &project_id, &id).await?;
    let bytes = tokio::fs::read(&shown.path)
        .await
        .map_err(|e| ApiError::internal(format!("The picture could not be read: {e}")))?;
    let kind = [
        (header::CONTENT_TYPE, "image/jpeg"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    Ok((kind, bytes).into_response())
}

async fn render_frame_response(
    media: StageMedia,
    doc: Arc<Document>,
    q: FrameQuery,
    is_head: bool,
) -> Result<Response, ApiError> {
    let scene = match q.scene.as_deref() {
        Some(sid) => doc
            .scenes
            .iter()
            .find(|s| s.id == sid)
            .ok_or_else(|| ApiError::not_found("Scene not found."))?,
        None => doc
            .scenes
            .first()
            .ok_or_else(|| ApiError::not_found("Project has no scenes."))?,
    };
    let scene_id = scene.id.clone();
    let time = q
        .time
        .filter(|t| t.is_finite())
        .unwrap_or(0.0)
        .clamp(0.0, scene.duration.max(0.0));
    let target_w = q.width.unwrap_or(960).clamp(64, 1920);
    let aspect = if scene.width > 0.0 && scene.height > 0.0 {
        scene.height / scene.width
    } else {
        9.0 / 16.0
    };
    let target_h = ((target_w as f64) * aspect).round().clamp(36.0, 1080.0) as u32;

    let png_bytes = tokio::task::spawn_blocking(move || {
        render_frame_png(&media, &doc, &scene_id, time, target_w, target_h)
    })
    .await
    .map_err(|e| ApiError::internal(format!("Frame render task failed: {e}")))??;

    let mut headers = HeaderMap::new();
    headers.insert(header::CONTENT_TYPE, HeaderValue::from_static("image/png"));
    headers.insert(
        header::CONTENT_LENGTH,
        HeaderValue::from_str(&png_bytes.len().to_string()).unwrap(),
    );
    headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    headers.insert(
        header::X_CONTENT_TYPE_OPTIONS,
        HeaderValue::from_static("nosniff"),
    );

    let body = if is_head {
        Body::empty()
    } else {
        Body::from(png_bytes)
    };
    let mut resp = Response::new(body);
    *resp.status_mut() = StatusCode::OK;
    *resp.headers_mut() = headers;
    Ok(resp)
}

fn render_frame_png(
    media: &StageMedia,
    doc: &Document,
    scene_id: &str,
    time: f64,
    width: u32,
    height: u32,
) -> Result<Vec<u8>, ApiError> {
    let opts = RenderFrameOptions {
        width: Some(width),
        height: Some(height),
        fps: doc.fps.map(|f| f.as_f64()).unwrap_or(30.0),
        ..RenderFrameOptions::default()
    };
    let rgba = media
        .compositor(doc)
        .and_then(|mut comp| comp.render_frame_rgba(doc, scene_id, time, &opts, Some(media)))
        .map_err(|e| ApiError::internal(format!("This frame could not be drawn: {e}")))?;

    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, width, height);
        encoder.set_color(png::ColorType::Rgba);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder
            .write_header()
            .map_err(|e| ApiError::internal(format!("PNG header error: {e}")))?;
        writer
            .write_image_data(&rgba)
            .map_err(|e| ApiError::internal(format!("PNG encode error: {e}")))?;
    }
    Ok(out)
}

fn validate_contained_file(
    allowed_roots: &[PathBuf],
    raw_path: &Path,
) -> Result<PathBuf, ApiError> {
    let meta = fs::symlink_metadata(raw_path)
        .map_err(|_| ApiError::not_found("Requested output file was not found."))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return Err(ApiError::forbidden("Output path must be a regular file."));
    }
    let real_target = fs::canonicalize(raw_path)
        .map_err(|_| ApiError::not_found("Requested output file could not be resolved."))?;
    for root in allowed_roots {
        if let Ok(real_root) = fs::canonicalize(root)
            && real_target.starts_with(&real_root)
            && real_target != real_root
        {
            return Ok(real_target);
        }
    }
    Err(ApiError::forbidden(
        "Requested output file is outside the allowed workspace directory.",
    ))
}

async fn dashboard_render_file_handler(
    State(state): State<ServerState>,
    method: Method,
    headers: HeaderMap,
    AxumPath(job_id): AxumPath<String>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    if !is_safe_id(&job_id) {
        return Err(ApiError::bad_request("Invalid render job ID."));
    }
    let job = state
        .service
        .render_jobs()
        .read()
        .await
        .get(&job_id)
        .cloned()
        .ok_or_else(|| ApiError::not_found("That render job was not found."))?;
    let raw_path = job
        .get("path")
        .and_then(Value::as_str)
        .ok_or_else(|| ApiError::not_found("That render has no finished file."))?;

    let mut allowed_roots = vec![state.service.config().data_dir.clone()];
    let export_folder = state.service.dashboard_state().settings().exports.folder;
    if !export_folder.is_empty() {
        allowed_roots.push(PathBuf::from(export_folder));
    }

    let safe_path = validate_contained_file(&allowed_roots, Path::new(raw_path))?;
    let mime = match job.get("format").and_then(Value::as_str) {
        Some("mp4") => "video/mp4",
        Some("webm") => "video/webm",
        Some("mov") => "video/quicktime",
        Some("gif") => "image/gif",
        Some("png") => "image/png",
        Some("apng") => "image/apng",
        Some("png-sequence") => "application/zip",
        Some("lottie") => "application/json",
        _ => mime_guess::from_path(&safe_path)
            .first_raw()
            .unwrap_or("application/octet-stream"),
    };
    let filename = safe_path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("render")
        .replace(['"', '\\', '\r', '\n'], "_");

    serve_regular_file(
        &headers,
        method == Method::HEAD,
        &safe_path,
        ServeFileOptions {
            mime,
            cache_control: "no-store",
            etag: None,
            csp: None,
            content_disposition: Some(format!("attachment; filename=\"{filename}\"")),
        },
    )
}

fn is_safe_seen_filename(name: &str) -> bool {
    if name.is_empty() || name.len() > 128 || name.contains("..") || name.starts_with('.') {
        return false;
    }
    let Some((stem, ext)) = name.rsplit_once('.') else {
        return false;
    };
    if stem.is_empty() || !matches!(ext, "png" | "jpg" | "jpeg" | "webp") {
        return false;
    }
    stem.bytes()
        .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_'))
}

async fn dashboard_seen_file_handler(
    State(state): State<ServerState>,
    method: Method,
    headers: HeaderMap,
    AxumPath((project_id, file)): AxumPath<(String, String)>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;
    if !is_safe_id(&project_id) || !is_safe_seen_filename(&file) {
        return Err(ApiError::bad_request(
            "That is not a valid look image path.",
        ));
    }
    let out_root = state
        .service
        .config()
        .data_dir
        .join("agent")
        .join("out")
        .join(percent_encode_component(&project_id));
    let target = out_root.join(&file);
    let safe_path = validate_contained_file(&[out_root], &target)?;
    let mime = match file.rsplit('.').next() {
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("webp") => "image/webp",
        _ => "image/png",
    };
    serve_regular_file(
        &headers,
        method == Method::HEAD,
        &safe_path,
        ServeFileOptions {
            mime,
            cache_control: "private, max-age=3600",
            etag: None,
            csp: None,
            content_disposition: None,
        },
    )
}

// ============================================================================
// Collaboration WebSocket Upgrade
// ============================================================================

async fn collaboration_ws_handler(
    ws: WebSocketUpgrade,
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<ShareQuery>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, q.share.as_deref(), &state).await?;
    let hub = Arc::clone(&state.ws);
    let state_clone = state.clone();
    Ok(ws
        .max_message_size(crate::ws::MAX_WS_PAYLOAD_BYTES)
        .on_upgrade(move |socket| hub.handle_socket(socket, access, state_clone)))
}
