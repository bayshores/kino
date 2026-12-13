//! `kino-server`: local HTTP, SSE, and WebSocket server exposing the agent verbs, dashboard API,
//! media streaming, and static UI assets.

use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::State;
use axum::routing::get;
use axum::{Json, Router};
use kino_agent::AgentService;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use thiserror::Error;

/// Configuration for the local kino HTTP server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerConfig {
    pub bind_addr: SocketAddr,
    pub token: Option<String>,
    pub cors_origin: Option<String>,
}

impl Default for ServerConfig {
    fn default() -> Self {
        Self {
            bind_addr: SocketAddr::from(([127, 0, 0, 1], 4317)),
            token: None,
            cors_origin: None,
        }
    }
}

/// Shared Axum router state.
#[derive(Clone)]
pub struct ServerState {
    pub service: Arc<AgentService>,
    pub config: ServerConfig,
}

/// Errors returned while binding or running the HTTP server.
#[derive(Debug, Error)]
pub enum ServerError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("agent error: {0}")]
    Agent(#[from] kino_agent::AgentError),

    #[error("server error: {0}")]
    Other(String),
}

async fn health(State(_state): State<ServerState>) -> Json<Value> {
    Json(json!({ "ok": true }))
}

/// Build the Axum router backed by `service` and `config`.
pub fn build_router(service: Arc<AgentService>, config: ServerConfig) -> Router {
    let state = ServerState { service, config };
    Router::new()
        .route("/api/health", get(health))
        .with_state(state)
}
