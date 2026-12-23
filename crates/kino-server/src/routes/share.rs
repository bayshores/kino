//! What a share link opens: the shared project, the viewer's facts, frames and comments
//! (`/api/shared-project`, `/api/share/{token}`).

use std::sync::Arc;

use axum::Json;
use axum::body::Body;
use axum::extract::{Path as AxumPath, Query, State};
use axum::http::{HeaderMap, HeaderValue, StatusCode, header};
use axum::response::{IntoResponse, Response};
use kino_agent::stage_media::StageMedia;
use kino_render_gpu::RenderFrameOptions;
use kino_schema::Document;
use kino_store::{Access, public_comments};
use serde::Deserialize;
use serde_json::{Value, json};

use super::ShareQuery;
use super::comments::{AddCommentPayload, create_comment_and_broadcast};
use crate::ServerState;
use crate::auth::{
    ApiError, HEADER_SHARE, authorize_request, authorize_share_token, require_comment,
    sanitize_json_secrets,
};

pub(super) async fn shared_project_handler(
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

/// The access a share link gives and its project. The header wins over the token in the address.
async fn open_share(
    headers: &HeaderMap,
    token: &str,
    state: &ServerState,
) -> Result<(Access, String), ApiError> {
    let token = headers
        .get(HEADER_SHARE)
        .and_then(|v| v.to_str().ok())
        .filter(|s| !s.is_empty())
        .unwrap_or(token);
    let access = authorize_share_token(token, state).await?;
    let project_id = access
        .project_id
        .clone()
        .ok_or_else(|| ApiError::forbidden("Invalid share grant."))?;
    Ok((access, project_id))
}

pub(super) async fn get_share_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(token): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let (access, project_id) = open_share(&headers, &token, &state).await?;
    let entry = state
        .service
        .store()
        .get_project(&project_id)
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
pub(super) struct FrameQuery {
    time: Option<f64>,
    scene: Option<String>,
    width: Option<u32>,
}

pub(super) async fn share_frame_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(token): AxumPath<String>,
    Query(q): Query<FrameQuery>,
) -> Result<Response, ApiError> {
    let (_, project_id) = open_share(&headers, &token, &state).await?;
    let entry = state
        .service
        .store()
        .get_project_readonly(&project_id)
        .await?
        .filter(|e| e.trashed_at.is_none())
        .ok_or_else(|| ApiError::forbidden("This shared file is unavailable."))?;

    render_frame_response(StageMedia::new(state.service.media()), entry.document, q).await
}

pub(super) async fn list_share_comments_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(token): AxumPath<String>,
) -> Result<Json<Value>, ApiError> {
    let (_, project_id) = open_share(&headers, &token, &state).await?;
    let entry = state
        .service
        .store()
        .get_project(&project_id)
        .await?
        .ok_or_else(|| ApiError::forbidden("This shared file is unavailable."))?;
    Ok(Json(sanitize_json_secrets(json!({
        "comments": public_comments(&entry.comments),
    }))))
}

pub(super) async fn add_share_comment_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(token): AxumPath<String>,
    Json(payload): Json<AddCommentPayload>,
) -> Result<Response, ApiError> {
    let (access, project_id) = open_share(&headers, &token, &state).await?;
    require_comment(&access)?;
    let created =
        create_comment_and_broadcast(&state, &project_id, &headers, &access, payload).await?;
    Ok((StatusCode::CREATED, Json(sanitize_json_secrets(created))).into_response())
}

async fn render_frame_response(
    media: StageMedia,
    doc: Arc<Document>,
    q: FrameQuery,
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

    let mut resp = Response::new(Body::from(png_bytes));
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
