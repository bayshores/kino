//! Media files: list, upload, and serving with byte ranges (`/api/media`).

use std::collections::BTreeSet;
use std::fs;

use axum::Json;
use axum::body::Bytes;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use kino_agent::media_import::{extension_for_mime, import_media_file, mime_for_file_name};
use kino_schema::MAX_UPLOAD_BYTES;
use kino_store::{Access, MediaRecord, is_valid_media_id, percent_decode_component};
use serde::Deserialize;
use serde_json::{Value, json};

use super::ShareQuery;
use crate::ServerState;
use crate::auth::{ApiError, HEADER_AGENT, authorize_request, require_edit};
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

#[derive(Debug, Default, Deserialize)]
pub(super) struct MediaUploadQuery {
    share: Option<String>,
    project: Option<String>,
}

pub(super) async fn upload_media_handler(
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
