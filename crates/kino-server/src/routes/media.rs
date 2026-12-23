//! Media files: list and serving with byte ranges (`/api/media`).

use std::collections::BTreeSet;

use axum::Json;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, Method};
use axum::response::Response;
use kino_store::{Access, MediaRecord, is_valid_media_id};
use serde_json::{Value, json};

use super::ShareQuery;
use crate::ServerState;
use crate::auth::{ApiError, authorize_request};
use crate::serve_file::serve_regular_file;

pub(super) async fn list_media_handler(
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

pub(super) async fn media_file_handler(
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
        &mime,
        cache_control,
    )
}

pub(super) async fn media_metadata_handler(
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
