//! `kino-mcp`: stdio Model Context Protocol (MCP) server exposing the ten kino tools.

use std::sync::Arc;

use kino_agent::{AgentService, ToolVerb};
use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Maximum estimated token budget for the MCP `tools/list` response.
pub const TOOL_LIST_TOKEN_BUDGET: usize = 5_800;

/// Configuration for the MCP stdio server.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerConfig {
    pub base_url: Option<String>,
    pub token: Option<String>,
    pub client_name: Option<String>,
}

/// Errors produced by the MCP server transport or dispatcher.
#[derive(Debug, Error)]
pub enum McpError {
    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("json error: {0}")]
    Json(#[from] serde_json::Error),

    #[error("agent error: {0}")]
    Agent(#[from] kino_agent::AgentError),

    #[error("mcp error: {0}")]
    Protocol(String),
}

/// MCP server handle bound to an [`AgentService`] and transport configuration.
#[derive(Clone)]
pub struct McpServer {
    service: Arc<AgentService>,
    config: McpServerConfig,
}

impl McpServer {
    pub fn new(service: Arc<AgentService>, config: McpServerConfig) -> Self {
        Self { service, config }
    }

    pub fn service(&self) -> &Arc<AgentService> {
        &self.service
    }

    pub fn config(&self) -> &McpServerConfig {
        &self.config
    }

    /// Return the ten tool verbs registered by this MCP server.
    pub fn verbs(&self) -> &'static [ToolVerb] {
        &ToolVerb::ALL
    }
}

/// Run the MCP server over stdio until EOF or shutdown.
pub async fn run_stdio(
    service: Arc<AgentService>,
    config: McpServerConfig,
) -> Result<(), McpError> {
    let _server = McpServer::new(service, config);
    Err(McpError::Protocol(
        "MCP stdio transport is not wired yet".to_string(),
    ))
}
