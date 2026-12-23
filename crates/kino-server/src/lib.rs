//! `kino-server`: Axum 0.8 HTTP, WebSocket, and SSE server exposing the agent verbs,
//! dashboard API, Stage Themes, media/render/look streaming, `runtime.json` discovery,
//! and the embedded slim Share-Link Web Viewer.

pub mod auth;
pub mod routes;
pub mod runtime;
pub mod sse;
pub mod stage_themes;
pub mod viewer;
pub mod ws;

use std::future::Future;
use std::net::SocketAddr;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use kino_agent::AgentService;
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::net::TcpListener;

use crate::auth::OwnerSessions;
use crate::routes::build_api_router;
use crate::runtime::{RuntimeFileGuard, RuntimeRecord, runtime_file_path};
use crate::sse::{DEFAULT_KEEPALIVE_INTERVAL, SseHub};
use crate::stage_themes::StageThemeManager;
use crate::ws::{CollaborationHub, DEFAULT_PEER_TIMEOUT};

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

/// Optional tuning knobs for tests or custom server embeddings without breaking [`ServerConfig`].
#[derive(Debug, Clone)]
pub struct ServerOptions {
    pub sse_keepalive: Duration,
    pub ws_peer_timeout: Duration,
    pub builtin_stage_themes_dir: Option<PathBuf>,
    pub write_runtime_json: bool,
}

impl Default for ServerOptions {
    fn default() -> Self {
        Self {
            sse_keepalive: DEFAULT_KEEPALIVE_INTERVAL,
            ws_peer_timeout: DEFAULT_PEER_TIMEOUT,
            builtin_stage_themes_dir: None,
            write_runtime_json: true,
        }
    }
}

/// Shared Axum router state.
#[derive(Clone)]
pub struct ServerState {
    pub service: Arc<AgentService>,
    pub config: ServerConfig,
    pub owner_sessions: OwnerSessions,
    pub sse: Arc<SseHub>,
    pub ws: Arc<CollaborationHub>,
    pub stage_themes: Arc<StageThemeManager>,
}

impl ServerState {
    /// Construct shared server state with default SSE/WS/Stage-Theme settings and bridge
    /// `AgentService::subscribe_events()` into the SSE hub.
    pub fn new(service: Arc<AgentService>, config: ServerConfig) -> Self {
        Self::with_options(service, config, ServerOptions::default())
    }

    /// Construct shared server state with explicit tuning options.
    pub fn with_options(
        service: Arc<AgentService>,
        config: ServerConfig,
        options: ServerOptions,
    ) -> Self {
        service.served_at(config.bind_addr.port());
        let sse = Arc::new(SseHub::with_keepalive(
            Arc::clone(service.dashboard_state()),
            options.sse_keepalive,
        ));
        let ws = Arc::new(CollaborationHub::with_timeout(options.ws_peer_timeout));
        let stage_themes = Arc::new(StageThemeManager::new(options.builtin_stage_themes_dir));

        if tokio::runtime::Handle::try_current().is_ok() {
            sse.bridge_agent_events(&service);
        }

        Self {
            service,
            config,
            owner_sessions: OwnerSessions::new(),
            sse,
            ws,
            stage_themes,
        }
    }

    /// Return the configured owner token, if any.
    pub fn owner_token(&self) -> Option<&str> {
        self.config.token.as_deref().filter(|t| !t.is_empty())
    }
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

/// Build the Axum router backed by `service` and `config`.
pub fn build_router(service: Arc<AgentService>, config: ServerConfig) -> Router {
    let state = ServerState::new(service, config);
    build_api_router(state)
}

/// Build the Axum router and return both the router and its shared [`ServerState`].
pub fn build_router_with_state(
    service: Arc<AgentService>,
    config: ServerConfig,
    options: ServerOptions,
) -> (Router, ServerState) {
    let state = ServerState::with_options(service, config, options);
    let router = build_api_router(state.clone());
    (router, state)
}

/// Handle returned by [`spawn_server`] representing a running live TCP server.
pub struct RunningServer {
    pub addr: SocketAddr,
    pub state: ServerState,
    pub runtime_path: Option<PathBuf>,
    shutdown_tx: Option<tokio::sync::oneshot::Sender<()>>,
    join_handle: Option<tokio::task::JoinHandle<Result<(), ServerError>>>,
}

impl RunningServer {
    pub fn base_url(&self) -> String {
        format!("http://{}", self.addr)
    }

    /// Gracefully shut down the server and remove `runtime.json` if written.
    pub async fn shutdown(mut self) -> Result<(), ServerError> {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
        if let Some(handle) = self.join_handle.take() {
            handle
                .await
                .map_err(|e| ServerError::Other(format!("server task join failed: {e}")))??;
        }
        Ok(())
    }
}

impl Drop for RunningServer {
    fn drop(&mut self) {
        if let Some(tx) = self.shutdown_tx.take() {
            let _ = tx.send(());
        }
    }
}

/// Bind `config.bind_addr`, write `runtime.json` (when enabled and loopback), and run
/// the Axum server until `shutdown` resolves.
pub async fn serve_with_shutdown<F>(
    service: Arc<AgentService>,
    config: ServerConfig,
    options: ServerOptions,
    shutdown: F,
) -> Result<(), ServerError>
where
    F: Future<Output = ()> + Send + 'static,
{
    if !auth::is_local_mode(config.bind_addr, config.cors_origin.as_deref())
        && config.token.as_deref().unwrap_or("").is_empty()
    {
        return Err(ServerError::Other(
            "Set an owner token before serving kino beyond localhost.".to_string(),
        ));
    }

    let listener = TcpListener::bind(config.bind_addr).await?;
    let actual_addr = listener.local_addr()?;

    let mut effective_config = config.clone();
    effective_config.bind_addr = actual_addr;

    let mut runtime_guard = if options.write_runtime_json && actual_addr.ip().is_loopback() {
        let token = effective_config
            .token
            .clone()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(runtime::generate_owner_token);
        effective_config.token = Some(token.clone());
        let record = RuntimeRecord::for_current_process(actual_addr.port(), token);
        let path = runtime_file_path(&service.config().data_dir);
        Some(RuntimeFileGuard::write(path, &record)?)
    } else {
        None
    };

    let (router, state) = build_router_with_state(service, effective_config, options);
    let sweeper = state.ws.spawn_expiry_sweeper();
    let sse_for_shutdown = Arc::clone(&state.sse);

    let result = axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            shutdown.await;
            sse_for_shutdown.shutdown();
        })
        .await
        .map_err(ServerError::Io);

    sweeper.abort();
    if let Some(ref mut guard) = runtime_guard {
        guard.cleanup();
    }
    result
}

/// Spawn a live server on `config.bind_addr` (commonly `127.0.0.1:0` in tests) and return a
/// [`RunningServer`] handle immediately once bound and ready.
pub async fn spawn_server(
    service: Arc<AgentService>,
    config: ServerConfig,
    options: ServerOptions,
) -> Result<RunningServer, ServerError> {
    if !auth::is_local_mode(config.bind_addr, config.cors_origin.as_deref())
        && config.token.as_deref().unwrap_or("").is_empty()
    {
        return Err(ServerError::Other(
            "Set an owner token before serving kino beyond localhost.".to_string(),
        ));
    }

    let listener = TcpListener::bind(config.bind_addr).await?;
    let actual_addr = listener.local_addr()?;

    let mut effective_config = config;
    effective_config.bind_addr = actual_addr;

    let mut runtime_guard = if options.write_runtime_json && actual_addr.ip().is_loopback() {
        let token = effective_config
            .token
            .clone()
            .filter(|t| !t.is_empty())
            .unwrap_or_else(runtime::generate_owner_token);
        effective_config.token = Some(token.clone());
        let record = RuntimeRecord::for_current_process(actual_addr.port(), token);
        let path = runtime_file_path(&service.config().data_dir);
        Some(RuntimeFileGuard::write(path, &record)?)
    } else {
        None
    };

    let runtime_path = runtime_guard.as_ref().map(|g| g.path().to_path_buf());
    let (router, state) = build_router_with_state(service, effective_config, options);
    let sweeper = state.ws.spawn_expiry_sweeper();
    let sse_for_shutdown = Arc::clone(&state.sse);
    let (shutdown_tx, shutdown_rx) = tokio::sync::oneshot::channel::<()>();

    let join_handle = tokio::spawn(async move {
        let res = axum::serve(listener, router)
            .with_graceful_shutdown(async move {
                let _ = shutdown_rx.await;
                sse_for_shutdown.shutdown();
            })
            .await
            .map_err(ServerError::Io);
        sweeper.abort();
        if let Some(ref mut guard) = runtime_guard {
            guard.cleanup();
        }
        res
    });

    Ok(RunningServer {
        addr: actual_addr,
        state,
        runtime_path,
        shutdown_tx: Some(shutdown_tx),
        join_handle: Some(join_handle),
    })
}

#[cfg(test)]
mod tests;
