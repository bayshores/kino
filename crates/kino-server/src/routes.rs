//! The server's router: the agent door, media, what a share link opens (project, comments,
//! frames, live room, viewer page), `kino watch`'s snapshot and stream, what waits for the
//! person (`attention`), and the background pack download. Settings, approvals, notes, shares and renders are not served here: the app and the
//! tools reach them through `AgentService`.

mod agent;
mod comments;
mod dashboard;
mod media;
mod projects;
mod share;

use std::sync::Arc;

use axum::extract::{Query, Request, State, WebSocketUpgrade};
use axum::http::HeaderMap;
use axum::middleware::{self, Next};
use axum::response::Response;
use axum::routing::{get, patch, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{Value, json};

use crate::ServerState;
use crate::auth::{ApiError, authorize_request, check_origin};
use crate::stage_themes::install_stage_theme_pack_handler;
use crate::viewer::{share_viewer_asset, share_viewer_page};

/// Build the full Axum 0.8 router with origin checks, auth guards, SSE, WS,
/// REST endpoints, and embedded Share Viewer.
pub fn build_api_router(state: ServerState) -> Router {
    let api_router = Router::new()
        .route("/api/health", get(health_handler))
        .route("/api/access", get(access_handler))
        // One project, for its owner or a share link
        .route("/api/projects/{id}", get(projects::get_project_handler))
        .route(
            "/api/projects/{id}/history",
            get(projects::project_history_handler),
        )
        .route(
            "/api/projects/{id}/comments",
            get(comments::list_project_comments_handler)
                .post(comments::add_project_comment_handler),
        )
        .route(
            "/api/projects/{id}/comments/{comment_id}",
            patch(comments::update_project_comment_handler)
                .delete(comments::delete_project_comment_handler),
        )
        // Share-link endpoints (tokenized + header)
        .route("/api/shared-project", get(share::shared_project_handler))
        .route("/api/share/{token}", get(share::get_share_handler))
        .route("/api/share/{token}/frame", get(share::share_frame_handler))
        .route(
            "/api/share/{token}/comments",
            get(share::list_share_comments_handler).post(share::add_share_comment_handler),
        )
        // Agent verb bridge
        .route("/api/agent/{verb}", post(agent::agent_verb_handler))
        // Media
        .route("/api/media", get(media::list_media_handler))
        .route(
            "/api/media/{id}",
            get(media::media_file_handler).head(media::media_file_handler),
        )
        .route(
            "/api/media/{id}/file",
            get(media::media_file_handler).head(media::media_file_handler),
        )
        .route(
            "/api/media/{id}/metadata",
            get(media::media_metadata_handler),
        )
        // `kino watch`
        .route(
            "/api/dashboard/snapshot",
            get(dashboard::dashboard_snapshot_handler),
        )
        .route(
            "/api/dashboard/stream",
            get(dashboard::dashboard_stream_handler),
        )
        // What waits for the person and what is wrong, for the app
        .route(
            "/api/dashboard/attention",
            get(dashboard::attention_handler),
        )
        .route(
            "/api/dashboard/attention/picture",
            get(dashboard::attention_picture_handler),
        )
        // The app's Settings download a background pack
        .route(
            "/api/stage-themes/install-pack",
            post(install_stage_theme_pack_handler),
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

async fn health_handler() -> Json<Value> {
    Json(json!({
        "ok": true,
        "ready": true,
        "version": env!("CARGO_PKG_VERSION"),
        "storage": "persistent",
        "rendering": "gpu",
    }))
}

async fn access_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    Query(q): Query<ShareQuery>,
) -> Result<Json<Value>, ApiError> {
    let access = authorize_request(&headers, q.share.as_deref(), &state).await?;
    Ok(Json(json!({ "access": access })))
}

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
