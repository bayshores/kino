//! Shared agent tool/verb contract for `kino-agent`, `kino-server`, `kino-mcp`, and `kino-cli`.

use std::fmt;
use std::path::PathBuf;
use std::str::FromStr;

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use thiserror::Error;

/// The ten top-level verbs exposed through the agent service, HTTP API, MCP server, and CLI.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ToolVerb {
    Status,
    Edit,
    Check,
    Inspect,
    Look,
    Render,
    Notes,
    Library,
    Project,
    History,
}

impl ToolVerb {
    /// All ten verbs in canonical order.
    pub const ALL: [ToolVerb; 10] = [
        ToolVerb::Status,
        ToolVerb::Edit,
        ToolVerb::Check,
        ToolVerb::Inspect,
        ToolVerb::Look,
        ToolVerb::Render,
        ToolVerb::Notes,
        ToolVerb::Library,
        ToolVerb::Project,
        ToolVerb::History,
    ];

    /// Canonical lowercase wire name matching `POST /api/agent/<verb>` and MCP tool names.
    pub const fn as_str(&self) -> &'static str {
        match self {
            ToolVerb::Status => "status",
            ToolVerb::Edit => "edit",
            ToolVerb::Check => "check",
            ToolVerb::Inspect => "inspect",
            ToolVerb::Look => "look",
            ToolVerb::Render => "render",
            ToolVerb::Notes => "notes",
            ToolVerb::Library => "library",
            ToolVerb::Project => "project",
            ToolVerb::History => "history",
        }
    }

    /// Parse a verb name (case-insensitive, surrounding whitespace ignored).
    pub fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "status" => Some(ToolVerb::Status),
            "edit" => Some(ToolVerb::Edit),
            "check" => Some(ToolVerb::Check),
            "inspect" => Some(ToolVerb::Inspect),
            "look" => Some(ToolVerb::Look),
            "render" => Some(ToolVerb::Render),
            "notes" => Some(ToolVerb::Notes),
            "library" => Some(ToolVerb::Library),
            "project" => Some(ToolVerb::Project),
            "history" => Some(ToolVerb::History),
            _ => None,
        }
    }

    /// Suggest the closest valid verb for an unknown verb name.
    pub fn closest(input: &str) -> Option<Self> {
        let needle = input.trim().to_ascii_lowercase();
        if needle.is_empty() {
            return None;
        }
        let mut best: Option<(Self, usize)> = None;
        for verb in Self::ALL {
            let dist = strsim::levenshtein(&needle, verb.as_str());
            if dist <= 3 && best.is_none_or(|(_, d)| dist < d) {
                best = Some((verb, dist));
            }
        }
        best.map(|(verb, _)| verb)
    }
}

impl fmt::Display for ToolVerb {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

impl FromStr for ToolVerb {
    type Err = AgentError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::parse(s).ok_or_else(|| {
            let hint = Self::closest(s)
                .map(|v| format!(" Did you mean \"{}\"?", v.as_str()))
                .unwrap_or_default();
            AgentError::InvalidInput(format!("Unknown verb \"{s}\".{hint}"))
        })
    }
}

/// Env var set when launching a provider turn whose selected model watches video natively.
pub const ENV_AGENT_WATCHES_VIDEO: &str = "KINO_AGENT_WATCHES_VIDEO";

/// True when `KINO_AGENT_WATCHES_VIDEO` enables native video watching for this process.
pub fn env_watches_video() -> bool {
    std::env::var(ENV_AGENT_WATCHES_VIDEO)
        .ok()
        .is_some_and(|v| matches!(v.trim(), "1" | "true" | "TRUE" | "yes" | "YES"))
}

/// Metadata identifying who invoked an agent verb and how gating/metering applies.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CallerContext {
    pub agent_id: Option<String>,
    pub agent_name: Option<String>,
    pub session_id: Option<String>,
    pub client: Option<String>,
    pub channel: String,
    pub project_id: Option<String>,
    pub cwd: Option<String>,
    pub allow_held: bool,
    pub force_stop: bool,
    #[serde(default)]
    pub watches_video: bool,
    pub meter_file: Option<PathBuf>,
    /// Set only when the person allowed this call in the app (approvals::run_approved); never read
    /// from the wire.
    #[serde(skip)]
    pub approved: Option<crate::approvals::Approved>,
}

impl Default for CallerContext {
    fn default() -> Self {
        Self {
            agent_id: None,
            agent_name: None,
            session_id: None,
            client: None,
            channel: "direct".to_string(),
            project_id: None,
            cwd: None,
            allow_held: false,
            force_stop: false,
            watches_video: false,
            meter_file: None,
            approved: None,
        }
    }
}

impl CallerContext {
    /// True when a person allowed this very call. A call Auto mode let go on still meets every
    /// check an agent's own call meets.
    pub fn person_approved(&self) -> bool {
        self.approved.as_ref().is_some_and(|call| !call.by_auto)
    }

    /// Create a caller context for a specific channel such as `"cli"`, `"mcp"`, or `"http"`.
    pub fn for_channel(channel: impl Into<String>) -> Self {
        Self {
            channel: channel.into(),
            watches_video: env_watches_video(),
            ..Self::default()
        }
    }
}

/// Uniform response envelope returned by every verb call.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolResponse {
    pub ok: bool,
    pub data: Value,
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub next: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    pub exit_code: i32,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub events: Vec<Value>,
}

impl ToolResponse {
    /// Construct a successful verb response with structured data and human-readable text.
    pub fn ok(data: Value, text: impl Into<String>) -> Self {
        Self {
            ok: true,
            data,
            text: text.into(),
            next: None,
            error_code: None,
            exit_code: 0,
            events: Vec::new(),
        }
    }

    /// Construct a structured error response without raising a transport-level failure.
    pub fn error(code: impl Into<String>, message: impl Into<String>) -> Self {
        let code = code.into();
        let message = message.into();
        let data = json!({
            "error": code,
            "reason": message,
        });
        Self {
            ok: false,
            data,
            text: message,
            next: None,
            error_code: Some(code),
            exit_code: 1,
            events: Vec::new(),
        }
    }

    /// Attach a suggested next call string to the response.
    pub fn with_next(mut self, next: impl Into<String>) -> Self {
        self.next = Some(next.into());
        self
    }

    /// Override the process exit code reported to CLI callers.
    pub fn with_exit_code(mut self, exit_code: i32) -> Self {
        self.exit_code = exit_code;
        self
    }

    /// Attach emitted dashboard/activity events to the response.
    pub fn with_events(mut self, events: Vec<Value>) -> Self {
        self.events = events;
        self
    }
}

/// Static configuration for an `AgentService` instance.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ServiceConfig {
    pub data_dir: PathBuf,
    pub repo_root: Option<PathBuf>,
    pub base_url: Option<String>,
    pub no_outside: bool,
    /// The yt-dlp that downloads YouTube references (None: KINO_YTDLP, else Homebrew's, else the
    /// one on the PATH).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ytdlp: Option<PathBuf>,
}

impl ServiceConfig {
    /// Create a default configuration rooted at `data_dir`.
    pub fn new(data_dir: impl Into<PathBuf>) -> Self {
        Self {
            data_dir: data_dir.into(),
            repo_root: None,
            base_url: None,
            no_outside: false,
            ytdlp: None,
        }
    }
}

/// Errors produced by `AgentService` and its verb handlers.
#[derive(Debug, Error)]
pub enum AgentError {
    #[error("store error: {0}")]
    Store(#[from] kino_store::StoreError),

    #[error("schema error: {0}")]
    Schema(#[from] kino_schema::SchemaError),

    #[error("render error: {0}")]
    Render(#[from] kino_render_gpu::RenderError),

    #[error("io error: {0}")]
    Io(#[from] std::io::Error),

    #[error("invalid input: {0}")]
    InvalidInput(String),

    #[error("held: {0}")]
    Held(String),

    #[error("stopped: {0}")]
    Stopped(String),

    #[error("locked: {0}")]
    Locked(String),

    #[error("not found: {0}")]
    NotFound(String),

    #[error("{0}")]
    Internal(String),
}

impl AgentError {
    /// Stable machine-readable error code for JSON envelopes and HTTP/MCP responses.
    pub fn code(&self) -> &'static str {
        match self {
            AgentError::Store(_) => "store_error",
            AgentError::Schema(_) => "schema_error",
            AgentError::Render(_) => "render_error",
            AgentError::Io(_) => "io_error",
            AgentError::InvalidInput(_) => "bad_input",
            AgentError::Held(_) => "held",
            AgentError::Stopped(_) => "stopped",
            AgentError::Locked(_) => "locked",
            AgentError::NotFound(_) => "not_found",
            AgentError::Internal(_) => "failed",
        }
    }

    /// Suggested CLI exit code for this error.
    pub fn exit_code(&self) -> i32 {
        match self {
            AgentError::InvalidInput(_) => 2,
            AgentError::Held(_) | AgentError::Stopped(_) | AgentError::Locked(_) => 3,
            AgentError::NotFound(_) => 4,
            _ => 1,
        }
    }

    /// Convert this error into a `ToolResponse` envelope with a single valid-JSON recovery `next:`.
    pub fn into_response(self) -> ToolResponse {
        let code = self.code().to_string();
        let exit_code = self.exit_code();
        let message = self.to_string();
        let lower = message.to_ascii_lowercase();
        let next = match &self {
            AgentError::NotFound(_) => {
                if lower.contains("operation") || lower.contains("unknown op") {
                    "library {\"topic\":\"op\"}"
                } else if lower.contains("project") {
                    "project {\"action\":\"list\"}"
                } else {
                    "status {}"
                }
            }
            AgentError::InvalidInput(_) => {
                if lower.contains("library topic") || lower.contains("unknown topic") {
                    "library {\"topic\":\"topics\"}"
                } else if lower.contains("operation") || lower.contains("op ") {
                    "library {\"topic\":\"op\"}"
                } else {
                    "status {}"
                }
            }
            AgentError::Held(_)
            | AgentError::Stopped(_)
            | AgentError::Locked(_)
            | AgentError::Store(_)
            | AgentError::Schema(_)
            | AgentError::Render(_)
            | AgentError::Io(_)
            | AgentError::Internal(_) => "status {}",
        };
        let mut answer = ToolResponse::error(code, message)
            .with_exit_code(exit_code)
            .with_next(next);
        crate::signal::attach(&mut answer);
        answer
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_single_json_next(next: Option<&str>) {
        let s = next.expect("next must be Some");
        assert!(!s.contains(" or "), "next must be a single call: {s}");
        let (_, json_part) = s.split_once(' ').expect("next must be '<verb> <json>'");
        let parsed: Value = serde_json::from_str(json_part).expect("next args must be valid JSON");
        assert!(parsed.is_object(), "next args must be a JSON object: {s}");
    }

    #[test]
    fn agent_error_into_response_always_includes_valid_json_next() {
        let cases = vec![
            (
                AgentError::InvalidInput("Unknown library topic \"foo\".".into()),
                "library {\"topic\":\"topics\"}",
            ),
            (
                AgentError::InvalidInput("Unknown operation \"bar\".".into()),
                "library {\"topic\":\"op\"}",
            ),
            (AgentError::InvalidInput("Bad value.".into()), "status {}"),
            (
                AgentError::NotFound("Project \"p1\" not found.".into()),
                "project {\"action\":\"list\"}",
            ),
            (
                AgentError::NotFound("Unknown operation \"baz\".".into()),
                "library {\"topic\":\"op\"}",
            ),
            (
                AgentError::NotFound("Scene \"s9\" not found.".into()),
                "status {}",
            ),
            (AgentError::Held("paused".into()), "status {}"),
            (AgentError::Stopped("waiting".into()), "status {}"),
            (AgentError::Locked("busy".into()), "status {}"),
            (AgentError::Internal("boom".into()), "status {}"),
        ];
        for (err, expected_next) in cases {
            let resp = err.into_response();
            assert!(!resp.ok);
            assert_single_json_next(resp.next.as_deref());
            assert_eq!(resp.next.as_deref(), Some(expected_next));
        }
    }
}
