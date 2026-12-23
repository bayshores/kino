//! Native Tokio subprocess and ACP JSON-RPC 2.0 providers for kino's agent backends:
//! - `claude-code`: `claude -p` with stream-json both ways + MCP config injection
//! - `codex`: `codex exec --json` stream parser
//! - `agy`: direct in-process Tokio `agy acp` JSON-RPC 2.0 client over stdin/stdout

use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use crate::tool_target::{redact_secrets, said_and_target, short_target};
use kino_store::{ensure_private_dir, write_atomic};
use regex_lite::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, watch};

use crate::types::AgentError;

/// MCP server name used inside Antigravity ACP sessions (distinct from the user's own "kino").
pub const ACP_SERVER_NAME: &str = "kino_app";

/// Claude Code built-in read/search tools allowed when `ProviderToolsMode::Read` is enabled.
pub const CLAUDE_READ_TOOLS: &[&str] = &["Read", "Glob", "Grep", "WebSearch", "WebFetch"];

const ACP_AUTH_REQUIRED: i64 = -32000;
const ACP_METHOD_NOT_FOUND: i64 = -32601;
const ACP_CHANGING_KINDS: &[&str] = &["execute", "edit", "delete", "move"];
const ACP_READING_KINDS: &[&str] = &["read", "search", "fetch"];
const NOISE_LIMIT: usize = 2_000;
const STDERR_LIMIT: usize = 4_096;
const STOP_GRACE_MS: u64 = 1_500;

/// Environment variables from a parent agent session that must never leak into child runs.
pub const PARENT_SESSION_ENV_VARS: &[&str] = &[
    "CLAUDECODE",
    "CLAUDE_CODE_SESSION_ID",
    "CLAUDE_CODE_ENTRYPOINT",
    "CLAUDE_PROJECT_DIR",
    "CODEX_THREAD_ID",
];

/// Supported agent CLI backends that kino can launch using the user's own install and login.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ProviderKind {
    #[serde(rename = "claude-code")]
    ClaudeCode,
    #[serde(rename = "codex")]
    Codex,
    #[serde(rename = "agy")]
    Agy,
}

impl ProviderKind {
    /// All supported providers in display order.
    pub const ALL: [ProviderKind; 3] = [
        ProviderKind::ClaudeCode,
        ProviderKind::Codex,
        ProviderKind::Agy,
    ];

    /// Canonical wire identifier.
    pub const fn as_str(self) -> &'static str {
        match self {
            ProviderKind::ClaudeCode => "claude-code",
            ProviderKind::Codex => "codex",
            ProviderKind::Agy => "agy",
        }
    }

    /// Whether kino can hand this app a note while it works, without stopping it.
    pub const fn hears_live_notes(self) -> bool {
        matches!(self, ProviderKind::ClaudeCode | ProviderKind::Agy)
    }

    /// Parse a provider kind or client label (case-insensitive).
    pub fn parse(raw: &str) -> Option<Self> {
        let lower = raw.trim().to_ascii_lowercase();
        if lower == "claude-code" || lower == "claude" || lower.contains("claude") {
            Some(ProviderKind::ClaudeCode)
        } else if lower == "codex" || lower.contains("codex") {
            Some(ProviderKind::Codex)
        } else if lower == "agy" || lower.contains("antigravity") {
            Some(ProviderKind::Agy)
        } else {
            None
        }
    }

    /// Human-readable application name.
    pub const fn label(self) -> &'static str {
        match self {
            ProviderKind::ClaudeCode => "Claude Code",
            ProviderKind::Codex => "Codex",
            ProviderKind::Agy => "Antigravity",
        }
    }

    /// Default executable name searched on PATH.
    pub const fn program(self) -> &'static str {
        match self {
            ProviderKind::ClaudeCode => "claude",
            ProviderKind::Codex => "codex",
            ProviderKind::Agy => "agy",
        }
    }

    /// Environment variable overriding the executable path.
    pub const fn env_var(self) -> &'static str {
        match self {
            ProviderKind::ClaudeCode => "KINO_CLAUDE",
            ProviderKind::Codex => "KINO_CODEX",
            ProviderKind::Agy => "KINO_AGY",
        }
    }

    /// Terminal command the person runs to sign in to the app.
    pub const fn sign_in_command(self) -> &'static str {
        match self {
            ProviderKind::ClaudeCode => "claude auth login",
            ProviderKind::Codex => "codex login",
            ProviderKind::Agy => "agy",
        }
    }

    /// Official installation URL.
    pub const fn install_url(self) -> &'static str {
        match self {
            ProviderKind::ClaudeCode => "https://code.claude.com/docs/en/overview",
            ProviderKind::Codex => "https://github.com/openai/codex",
            ProviderKind::Agy => "https://antigravity.google/download",
        }
    }

    /// Prompt hint describing how kino tools appear to this provider.
    pub const fn tools_hint(self) -> &'static str {
        match self {
            ProviderKind::ClaudeCode => "mcp__kino__*",
            ProviderKind::Codex => "the tools of the kino MCP server",
            ProviderKind::Agy => "mcp_kino_app_*",
        }
    }
}

/// Tool permission scope granted to an agent turn.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ProviderToolsMode {
    /// Only kino's MCP tools are allowed; no shell or filesystem tools.
    #[default]
    KinoOnly,
    /// Kino's MCP tools plus read-only file/web search tools.
    Read,
}

impl ProviderToolsMode {
    pub fn parse(raw: &str) -> Self {
        if raw.trim().eq_ignore_ascii_case("read") {
            Self::Read
        } else {
            Self::KinoOnly
        }
    }
}

/// MCP server launch specification injected into a provider turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct McpServerSpec {
    pub command: String,
    #[serde(default)]
    pub args: Vec<String>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
}

/// Configuration for running one provider turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderConfig {
    pub kind: ProviderKind,
    pub program: PathBuf,
    pub cwd: PathBuf,
    pub folder: PathBuf,
    pub mcp: McpServerSpec,
    #[serde(default)]
    pub session: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    /// The effort level to start the app with (`None`: the app decides).
    #[serde(default)]
    pub effort: Option<String>,
    #[serde(default)]
    pub tools: ProviderToolsMode,
    #[serde(default = "default_true")]
    pub stream: bool,
    /// True when the chosen model watches video natively (sets `KINO_AGENT_WATCHES_VIDEO=1`).
    #[serde(default)]
    pub watches_video: bool,
    #[serde(default)]
    pub env_overrides: BTreeMap<String, String>,
}

fn default_true() -> bool {
    true
}

/// Normalized streaming turn event emitted by every provider backend.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ChatStreamEvent {
    Session {
        id: String,
    },
    Words {
        text: String,
    },
    Said {
        text: String,
    },
    Thinking,
    Tool {
        name: String,
        /// The agent's own one-line reason for the call, when it gave one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        said: Option<String>,
        /// What the call touches: a command, path, pattern, query or URL (secrets masked).
        #[serde(default, skip_serializing_if = "Option::is_none")]
        target: Option<String>,
    },
    ToolDone {
        ok: bool,
    },
    Problem {
        text: String,
    },
    PermissionRequest {
        id: String,
        tool_name: String,
        kind: String,
        allowed: bool,
    },
    End {
        ok: bool,
        text: String,
        error: Option<String>,
        signed_out: bool,
    },
}

/// Final summary of a completed provider turn.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProviderTurnResult {
    pub ok: bool,
    pub text: String,
    pub error: Option<String>,
    pub session: Option<String>,
    pub signed_out: bool,
    pub cancelled: bool,
}

/// Return true when command output indicates an app is signed out or missing credentials.
pub fn is_signed_out_text(text: &str) -> bool {
    let re = Regex::new(
        r"(?i)not (logged|signed) in|logged out|log ?in required|please (run )?.{0,40}log ?in|sign in to|unauthori[sz]ed|unauthenticated|authentication|invalid api key|no credentials|credentials?\b|\b401\b",
    )
    .expect("valid regex");
    re.is_match(text)
}

/// Build one plain-English sentence explaining why an agent provider turn failed.
pub fn failure_words(kind: ProviderKind, output: &str, exit_code: Option<i32>) -> String {
    let label = kind.label();
    if is_signed_out_text(output) {
        return format!(
            "{label} is not signed in. Run {} in a terminal, then try again.",
            kind.sign_in_command()
        );
    }
    let old_re = Regex::new(
        r"(?i)unknown (option|argument|flag)|unexpected argument|unrecognized (option|argument|subcommand)",
    )
    .expect("valid regex");
    if old_re.is_match(output) {
        return format!("Your {label} is too old for kino. Update it, then try again.");
    }
    let missing_chat_re =
        Regex::new(r"(?i)no conversation found|(session|thread|conversation).{0,40}not found")
            .expect("valid regex");
    if missing_chat_re.is_match(output) {
        return format!("{label} could not find this chat.");
    }
    let limit_re = Regex::new(r"(?i)rate limit|usage limit|quota|\b429\b").expect("valid regex");
    if limit_re.is_match(output) {
        return format!("{label} reached your plan's limit. Try again later.");
    }
    let last_line = output
        .lines()
        .map(str::trim)
        .rfind(|line| !line.is_empty())
        .unwrap_or("");
    let cleaned: String = last_line
        .chars()
        .filter(|ch| !ch.is_control())
        .take(160)
        .collect();
    if !cleaned.is_empty() {
        let ended = if cleaned.ends_with(['.', '!', '?']) {
            cleaned
        } else {
            format!("{cleaned}.")
        };
        format!("{label} stopped: {ended}")
    } else if let Some(code) = exit_code {
        format!("{label} stopped (exit code {code}).")
    } else {
        format!("{label} stopped.")
    }
}

/// Construct a sanitized child environment without kino internal secrets or parent agent sessions.
pub fn sanitized_agent_env(
    base: &HashMap<String, String>,
    overrides: &BTreeMap<String, String>,
) -> HashMap<String, String> {
    let mut env = HashMap::new();
    for (key, value) in base {
        let is_internal = key.starts_with("KINO_")
            || key.starts_with("MOTION_")
            || key.starts_with("OPEN_MOTION_")
            || key == "ELECTRON_RUN_AS_NODE";
        let is_parent = PARENT_SESSION_ENV_VARS.contains(&key.as_str());
        if !is_internal && !is_parent {
            env.insert(key.clone(), value.clone());
        }
    }
    for (key, value) in overrides {
        env.insert(key.clone(), value.clone());
    }
    env
}

/// Propagate `KINO_AGENT_WATCHES_VIDEO=1` into both the spawned agent env and its MCP server env
/// when the chosen model watches video natively; clear it otherwise.
pub fn apply_watches_video_env(
    child_env: &mut HashMap<String, String>,
    mcp_env: &mut BTreeMap<String, String>,
    watches_video: bool,
) {
    let key = crate::types::ENV_AGENT_WATCHES_VIDEO;
    if watches_video {
        child_env.insert(key.to_string(), "1".to_string());
        mcp_env.insert(key.to_string(), "1".to_string());
    } else {
        child_env.remove(key);
        mcp_env.remove(key);
    }
}

/// Write a private `mcp.json` file in `folder` for Claude Code `--mcp-config` injection.
pub fn write_claude_mcp_config(folder: &Path, mcp: &McpServerSpec) -> Result<PathBuf, AgentError> {
    ensure_private_dir(folder)?;
    let path = folder.join("mcp.json");
    let body = json!({
        "mcpServers": {
            "kino": {
                "command": mcp.command,
                "args": mcp.args,
                "env": mcp.env,
            }
        }
    });
    let serialized = serde_json::to_vec_pretty(&body)
        .map_err(|e| AgentError::Internal(format!("failed to serialize mcp.json: {e}")))?;
    write_atomic(&path, &serialized)?;
    Ok(path)
}

/// Build CLI arguments for one Claude Code turn.
pub fn build_claude_args(config: &ProviderConfig, prompt: &str) -> Vec<String> {
    let read_mode = config.tools == ProviderToolsMode::Read;
    let mut args = vec!["-p".to_string()];
    if config.stream {
        // The prompt and any live notes arrive on stdin; the replay says when each was read.
        args.extend([
            "--input-format".to_string(),
            "stream-json".to_string(),
            "--replay-user-messages".to_string(),
        ]);
    } else {
        args.push(prompt.to_string());
    }
    if let Some(session) = &config.session {
        args.push("--resume".to_string());
        args.push(session.clone());
    }
    args.push("--mcp-config".to_string());
    args.push(
        config
            .folder
            .join("mcp.json")
            .to_string_lossy()
            .into_owned(),
    );
    args.push("--strict-mcp-config".to_string());
    args.push("--tools".to_string());
    args.push(if read_mode {
        CLAUDE_READ_TOOLS.join(",")
    } else {
        String::new()
    });
    args.push("--allowedTools".to_string());
    let mut allowed = vec!["mcp__kino".to_string()];
    if read_mode {
        allowed.extend(CLAUDE_READ_TOOLS.iter().map(|tool| (*tool).to_string()));
    }
    args.push(allowed.join(","));
    if let Some(model) = &config.model {
        args.push("--model".to_string());
        args.push(model.clone());
    }
    if let Some(effort) = &config.effort {
        args.push("--effort".to_string());
        args.push(effort.clone());
    }
    if config.stream {
        args.extend([
            "--output-format".to_string(),
            "stream-json".to_string(),
            "--verbose".to_string(),
            "--include-partial-messages".to_string(),
        ]);
    } else {
        args.extend(["--output-format".to_string(), "json".to_string()]);
    }
    args
}

/// One message for `claude -p --input-format stream-json`: the line to write and its id.
fn claude_input_line(text: &str) -> (String, String) {
    let id = uuid::Uuid::new_v4().to_string();
    let message = json!({
        "type": "user",
        "uuid": id,
        "message": { "role": "user", "content": [{ "type": "text", "text": text }] },
    });
    (format!("{message}\n"), id)
}

/// Parse one JSON line printed by `claude -p --output-format stream-json --verbose`.
pub fn parse_claude_stream_line(line: &str) -> Vec<ChatStreamEvent> {
    let Ok(parsed) = serde_json::from_str::<Value>(line.trim()) else {
        return Vec::new();
    };
    let kind = parsed.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "system" => {
            if parsed.get("subtype").and_then(Value::as_str) == Some("init")
                && let Some(id) = parsed.get("session_id").and_then(Value::as_str)
                && !id.is_empty()
            {
                return vec![ChatStreamEvent::Session { id: id.to_string() }];
            }
            Vec::new()
        }
        "stream_event" => {
            let ev = parsed.get("event");
            let ev_type = ev.and_then(|e| e.get("type")).and_then(Value::as_str);
            if ev_type == Some("content_block_start")
                && ev
                    .and_then(|e| e.get("content_block"))
                    .and_then(|b| b.get("type"))
                    .and_then(Value::as_str)
                    == Some("thinking")
            {
                return vec![ChatStreamEvent::Thinking];
            }
            let delta = ev
                .filter(|e| e.get("type").and_then(Value::as_str) == Some("content_block_delta"))
                .and_then(|e| e.get("delta"));
            if let Some(delta) = delta {
                let delta_type = delta.get("type").and_then(Value::as_str);
                if delta_type == Some("text_delta")
                    && let Some(text) = delta.get("text").and_then(Value::as_str)
                    && !text.is_empty()
                {
                    return vec![ChatStreamEvent::Words {
                        text: text.to_string(),
                    }];
                }
                if delta_type == Some("thinking_delta") {
                    return vec![ChatStreamEvent::Thinking];
                }
            }
            Vec::new()
        }
        "user" => {
            let content = parsed
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut events = Vec::new();
            for part in &content {
                if part.get("type").and_then(Value::as_str) == Some("tool_result") {
                    let ok = !part
                        .get("is_error")
                        .and_then(Value::as_bool)
                        .unwrap_or(false);
                    events.push(ChatStreamEvent::ToolDone { ok });
                }
            }
            events
        }
        "assistant" => {
            let content = parsed
                .get("message")
                .and_then(|m| m.get("content"))
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            let mut events = Vec::new();
            let text: String = content
                .iter()
                .filter(|part| part.get("type").and_then(Value::as_str) == Some("text"))
                .filter_map(|part| part.get("text").and_then(Value::as_str))
                .collect();
            if !text.trim().is_empty() {
                events.push(ChatStreamEvent::Said { text });
            }
            for part in &content {
                if part.get("type").and_then(Value::as_str) == Some("tool_use") {
                    let name = part
                        .get("name")
                        .and_then(Value::as_str)
                        .unwrap_or("")
                        .to_string();
                    let input = part.get("input").unwrap_or(&Value::Null);
                    let (said, target) = said_and_target(input);
                    events.push(ChatStreamEvent::Tool { name, said, target });
                }
            }
            events
        }
        "result" => {
            let is_error = parsed
                .get("is_error")
                .and_then(Value::as_bool)
                .unwrap_or(false);
            let subtype = parsed.get("subtype").and_then(Value::as_str).unwrap_or("");
            let ok = !is_error && subtype == "success";
            let result_text = parsed
                .get("result")
                .and_then(Value::as_str)
                .unwrap_or("")
                .to_string();
            let signed_out = !ok && is_signed_out_text(&result_text);
            let error = if ok {
                None
            } else if !result_text.is_empty() {
                Some(result_text.clone())
            } else {
                Some(subtype.replace('_', " "))
            };
            vec![ChatStreamEvent::End {
                ok,
                text: if ok { result_text } else { String::new() },
                error,
                signed_out,
            }]
        }
        _ => Vec::new(),
    }
}

fn toml_string(value: &str) -> String {
    serde_json::to_string(value).unwrap_or_else(|_| "\"\"".to_string())
}

/// Build CLI arguments for one Codex turn (`codex exec --json`).
pub fn build_codex_args(config: &ProviderConfig, prompt: &str) -> Vec<String> {
    let args_toml: Vec<String> = config.mcp.args.iter().map(|a| toml_string(a)).collect();
    let mut settings = vec![
        format!(
            "mcp_servers.kino.command={}",
            toml_string(&config.mcp.command)
        ),
        format!("mcp_servers.kino.args=[{}]", args_toml.join(",")),
    ];
    if !config.mcp.env.is_empty() {
        let pairs: Vec<String> = config
            .mcp
            .env
            .iter()
            .map(|(k, v)| format!("{k}={}", toml_string(v)))
            .collect();
        settings.push(format!("mcp_servers.kino.env={{{}}}", pairs.join(",")));
    }
    settings.push("mcp_servers.kino.default_tools_approval_mode=\"approve\"".to_string());
    settings.push("sandbox_mode=\"read-only\"".to_string());

    let mut options = vec![
        "--skip-git-repo-check".to_string(),
        "-o".to_string(),
        config
            .folder
            .join("last.txt")
            .to_string_lossy()
            .into_owned(),
    ];
    for setting in settings {
        options.push("-c".to_string());
        options.push(setting);
    }
    if config.tools != ProviderToolsMode::Read {
        options.push("--disable".to_string());
        options.push("shell_tool".to_string());
    }
    if let Some(model) = &config.model {
        options.push("-m".to_string());
        options.push(model.clone());
    }
    if let Some(effort) = &config.effort {
        options.push("-c".to_string());
        options.push(format!("model_reasoning_effort={}", toml_string(effort)));
    }
    if config.stream {
        options.push("--json".to_string());
    }

    let mut args = vec!["exec".to_string()];
    if let Some(session) = &config.session {
        args.push("resume".to_string());
        args.extend(options);
        args.push(session.clone());
        args.push(prompt.to_string());
    } else {
        args.push("-C".to_string());
        args.push(config.cwd.to_string_lossy().into_owned());
        args.extend(options);
        args.push(prompt.to_string());
    }
    args
}

/// Parse one JSON line printed by `codex exec --json`.
pub fn parse_codex_stream_line(line: &str) -> Vec<ChatStreamEvent> {
    let Ok(parsed) = serde_json::from_str::<Value>(line.trim()) else {
        return Vec::new();
    };
    let kind = parsed.get("type").and_then(Value::as_str).unwrap_or("");
    match kind {
        "thread.started" => {
            if let Some(id) = parsed.get("thread_id").and_then(Value::as_str)
                && !id.is_empty()
            {
                return vec![ChatStreamEvent::Session { id: id.to_string() }];
            }
            Vec::new()
        }
        "item.completed" => {
            if let Some(item) = parsed.get("item") {
                match item.get("type").and_then(Value::as_str) {
                    Some("agent_message") => {
                        if let Some(text) = item.get("text").and_then(Value::as_str)
                            && !text.trim().is_empty()
                        {
                            return vec![ChatStreamEvent::Said {
                                text: text.to_string(),
                            }];
                        }
                    }
                    Some("mcp_tool_call" | "command_execution" | "web_search" | "file_change") => {
                        let ok = item.get("status").and_then(Value::as_str) != Some("failed");
                        return vec![ChatStreamEvent::ToolDone { ok }];
                    }
                    _ => {}
                }
            }
            Vec::new()
        }
        "item.started" => {
            let Some(item) = parsed.get("item") else {
                return Vec::new();
            };
            match item.get("type").and_then(Value::as_str) {
                Some("mcp_tool_call") => {
                    let server = item.get("server").and_then(Value::as_str).unwrap_or("mcp");
                    let tool = item.get("tool").and_then(Value::as_str).unwrap_or("tool");
                    let (said, target) =
                        said_and_target(item.get("arguments").unwrap_or(&Value::Null));
                    vec![ChatStreamEvent::Tool {
                        name: format!("{server}.{tool}"),
                        said,
                        target,
                    }]
                }
                Some("command_execution") => {
                    let (said, target) = said_and_target(item);
                    vec![ChatStreamEvent::Tool {
                        name: "shell".to_string(),
                        said,
                        target,
                    }]
                }
                Some("web_search") => {
                    let (said, target) = said_and_target(item);
                    vec![ChatStreamEvent::Tool {
                        name: "web search".to_string(),
                        said,
                        target,
                    }]
                }
                Some("file_change") => {
                    let first = item
                        .get("changes")
                        .and_then(Value::as_array)
                        .and_then(|changes| changes.first())
                        .unwrap_or(&Value::Null);
                    let (_, target) = said_and_target(first);
                    vec![ChatStreamEvent::Tool {
                        name: "file change".to_string(),
                        said: None,
                        target,
                    }]
                }
                _ => Vec::new(),
            }
        }
        "turn.completed" => vec![ChatStreamEvent::End {
            ok: true,
            text: String::new(),
            error: None,
            signed_out: false,
        }],
        "turn.failed" => {
            let message = parsed
                .get("error")
                .and_then(|e| e.get("message"))
                .and_then(Value::as_str)
                .unwrap_or("the turn failed")
                .to_string();
            let signed_out = is_signed_out_text(&message);
            vec![ChatStreamEvent::End {
                ok: false,
                text: String::new(),
                error: Some(message),
                signed_out,
            }]
        }
        "error" => {
            if let Some(message) = parsed.get("message").and_then(Value::as_str)
                && !message.is_empty()
            {
                return vec![ChatStreamEvent::Problem {
                    text: message.to_string(),
                }];
            }
            Vec::new()
        }
        _ => Vec::new(),
    }
}

/// Line-buffered turn parser guaranteeing at most one normalized `ChatStreamEvent::End`.
#[derive(Debug)]
pub struct TurnStreamParser {
    kind: ProviderKind,
    buffer: String,
    noise: String,
    last_said: String,
    problem: String,
    ended: bool,
}

impl TurnStreamParser {
    pub fn new(kind: ProviderKind) -> Self {
        Self {
            kind,
            buffer: String::new(),
            noise: String::new(),
            last_said: String::new(),
            problem: String::new(),
            ended: false,
        }
    }

    pub fn push(&mut self, chunk: &str) -> Vec<ChatStreamEvent> {
        self.buffer.push_str(chunk);
        let mut raw = Vec::new();
        while let Some(idx) = self.buffer.find('\n') {
            let line = self.buffer[..idx].trim().to_string();
            self.buffer.drain(..=idx);
            if line.is_empty() {
                continue;
            }
            let parsed = match self.kind {
                ProviderKind::ClaudeCode => parse_claude_stream_line(&line),
                ProviderKind::Codex => parse_codex_stream_line(&line),
                ProviderKind::Agy => Vec::new(),
            };
            if parsed.is_empty() && serde_json::from_str::<Value>(&line).is_err() {
                self.noise.push('\n');
                self.noise.push_str(&line);
                if self.noise.len() > NOISE_LIMIT {
                    let drop_to = self.noise.len() - NOISE_LIMIT;
                    let start = self.noise.ceil_char_boundary(drop_to);
                    self.noise.drain(..start);
                }
            }
            raw.extend(parsed);
        }
        self.shape(raw)
    }

    pub fn finish(&mut self, exit_code: Option<i32>, stderr: &str) -> Vec<ChatStreamEvent> {
        let mut out = if !self.buffer.trim().is_empty() {
            self.push("\n")
        } else {
            Vec::new()
        };
        if self.ended {
            return out;
        }
        let ok = exit_code == Some(0);
        let fallback_err = if ok {
            None
        } else if !self.problem.is_empty() {
            Some(self.problem.clone())
        } else if !stderr.trim().is_empty() {
            Some(stderr.trim().to_string())
        } else if !self.noise.trim().is_empty() {
            Some(self.noise.trim().to_string())
        } else {
            Some(format!("exit code {}", exit_code.unwrap_or(1)))
        };
        let signed_out = fallback_err.as_deref().is_some_and(is_signed_out_text);
        let end_event = ChatStreamEvent::End {
            ok,
            text: self.last_said.clone(),
            error: fallback_err,
            signed_out,
        };
        out.extend(self.shape(vec![end_event]));
        out
    }

    fn shape(&mut self, events: Vec<ChatStreamEvent>) -> Vec<ChatStreamEvent> {
        let mut out = Vec::with_capacity(events.len());
        for event in events {
            match event {
                ChatStreamEvent::Said { ref text } => {
                    self.last_said = text.clone();
                    out.push(event);
                }
                ChatStreamEvent::Problem { ref text } => {
                    self.problem = text.clone();
                    out.push(event);
                }
                ChatStreamEvent::End {
                    ok,
                    text,
                    error,
                    signed_out,
                } => {
                    if self.ended {
                        continue;
                    }
                    self.ended = true;
                    if ok {
                        let final_text = if text.is_empty() {
                            self.last_said.clone()
                        } else {
                            text
                        };
                        out.push(ChatStreamEvent::End {
                            ok: true,
                            text: final_text,
                            error: None,
                            signed_out: false,
                        });
                    } else {
                        let raw_err = error.unwrap_or_else(|| self.problem.clone());
                        let formatted = if signed_out {
                            failure_words(self.kind, "not signed in", None)
                        } else if raw_err.starts_with(self.kind.label()) {
                            raw_err
                        } else {
                            failure_words(self.kind, &raw_err, None)
                        };
                        out.push(ChatStreamEvent::End {
                            ok: false,
                            text: String::new(),
                            error: Some(formatted),
                            signed_out: signed_out || is_signed_out_text(&self.problem),
                        });
                    }
                }
                other => out.push(other),
            }
        }
        out
    }
}

/// The reason and target of one ACP `tool_call` update: `rawInput` (or `args`) first, then the
/// first `locations` path, then the title when it is not just the tool name.
fn acp_tool_said_and_target(update: &Value) -> (Option<String>, Option<String>) {
    let input = update
        .get("rawInput")
        .or_else(|| update.get("args"))
        .unwrap_or(&Value::Null);
    let (said, target) = said_and_target(input);
    let target = target.or_else(|| {
        let location = update
            .get("locations")
            .and_then(Value::as_array)
            .and_then(|places| places.first())
            .unwrap_or(&Value::Null);
        said_and_target(location).1
    });
    let target = target.or_else(|| {
        let title = update.get("title").and_then(Value::as_str)?.trim();
        let name = update.get("name").and_then(Value::as_str).unwrap_or("");
        // When `call_mcp_tool` promotes `title` to the tool name (or ACP sends "MCP Tool <x>"),
        // do not repeat that same title in `target` (which caused "MCP Tool notes MCP Tool notes").
        let title_is_name =
            title == name || name == "call_mcp_tool" || title.starts_with("MCP Tool ");
        (!title.is_empty() && !title_is_name).then(|| short_target(&redact_secrets(title)))
    });
    (said, target)
}

/// Strict permission allowlist for `agy acp` `session/request_permission`.
///
/// Allows kino's own MCP tools (on non-changing, non-reading tool kinds) and, when `tools` is
/// `ProviderToolsMode::Read`, read-only kinds (`read`, `search`, `fetch`). All mutating or
/// shell-executing kinds (`execute`, `edit`, `delete`, `move`) are always rejected.
pub fn may_run_acp_tool(tool_call: &Value, tools: ProviderToolsMode, server: &str) -> bool {
    let kind = tool_call
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or("other");
    if ACP_CHANGING_KINDS.contains(&kind) {
        return false;
    }
    if ACP_READING_KINDS.contains(&kind) {
        return tools == ProviderToolsMode::Read;
    }
    let name = tool_call.get("name").and_then(Value::as_str).unwrap_or("");
    let title = tool_call.get("title").and_then(Value::as_str).unwrap_or("");
    let combined = format!("{name} {title}");
    let pattern = format!(
        r#"(^|[\s"'`(])(mcp_{{1,2}})?{}(_{{1,2}}|[.:/])[A-Za-z]"#,
        regex_escape(server)
    );
    Regex::new(&pattern)
        .map(|re| re.is_match(&combined))
        .unwrap_or(false)
}

fn regex_escape(literal: &str) -> String {
    let mut out = String::with_capacity(literal.len());
    for ch in literal.chars() {
        if matches!(
            ch,
            '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$'
        ) {
            out.push('\\');
        }
        out.push(ch);
    }
    out
}

/// Construct the JSON-RPC result for an ACP `session/request_permission` request.
pub fn acp_permission_answer(params: &Value, tools: ProviderToolsMode) -> (Value, bool) {
    let tool_call = params.get("toolCall").unwrap_or(&Value::Null);
    let allowed = may_run_acp_tool(tool_call, tools, ACP_SERVER_NAME);
    let wanted: &[&str] = if allowed {
        &["allow_once", "allow_always"]
    } else {
        &["reject_once", "reject_always"]
    };
    let options = params
        .get("options")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    let selected = wanted.iter().find_map(|want| {
        options.iter().find_map(|opt| {
            if opt.get("kind").and_then(Value::as_str) == Some(*want) {
                opt.get("optionId").and_then(Value::as_str)
            } else {
                None
            }
        })
    });
    let outcome = match selected {
        Some(option_id) => json!({ "outcome": "selected", "optionId": option_id }),
        None => json!({ "outcome": "cancelled" }),
    };
    (json!({ "outcome": outcome }), allowed)
}

fn acp_stop_reason_message(label: &str, reason: &str) -> String {
    let phrase = match reason {
        "cancelled" => "stopped".to_string(),
        "refusal" => "refused the request".to_string(),
        "max_tokens" => "ran out of room in this chat".to_string(),
        "max_turn_requests" => "reached its limit of steps for one turn".to_string(),
        other => format!("stopped ({other})"),
    };
    format!("{label} {phrase}.")
}

/// Direct in-process JSON-RPC 2.0 ACP client turn over any async read/write stream pair
/// (real `agy acp` stdin/stdout or in-memory `tokio::io::duplex` pipes in tests).
///
/// A note that arrives in `notes` while the agent works goes out as another `session/prompt` in the
/// same session. The agent then answers the earlier prompt at once and carries on with its place
/// kept, so the turn is over when every prompt has its answer. An agent that refuses a second
/// prompt gets the note as soon as the running one ends.
pub async fn run_acp_turn_over_io<W, R, F>(
    writer: &mut W,
    reader: &mut R,
    config: &ProviderConfig,
    prompt: &str,
    mut on_event: F,
    mut cancel_rx: watch::Receiver<bool>,
    notes: &mut NoteReceiver,
) -> ProviderTurnResult
where
    W: AsyncWrite + Unpin,
    R: AsyncBufRead + Unpin,
    F: FnMut(ChatStreamEvent),
{
    let label = ProviderKind::Agy.label();
    let mut next_id: u64 = 1;
    let mut session_id = config.session.clone();
    let mut live = false;
    let mut active_text = String::new();
    let mut last_said = String::new();
    let mut cancelled = false;

    let flush_said = |active: &mut String, last: &mut String, emit: &mut F| {
        if !active.trim().is_empty() {
            *last = active.clone();
            emit(ChatStreamEvent::Said {
                text: active.clone(),
            });
        }
        active.clear();
    };

    fn prompt_params(session: Option<&str>, text: &str) -> Value {
        json!({ "sessionId": session, "prompt": [{ "type": "text", "text": text }] })
    }

    // Helper: write one JSON-RPC request and return its id.
    async fn send_request<W2: AsyncWrite + Unpin>(
        writer: &mut W2,
        next_id: &mut u64,
        method: &str,
        params: Value,
    ) -> Result<u64, String> {
        let id = *next_id;
        *next_id += 1;
        let request = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
        let line = format!("{request}\n");
        let sent = writer.write_all(line.as_bytes()).await;
        sent.map_err(|e| e.to_string())?;
        writer.flush().await.map_err(|e| e.to_string())?;
        Ok(id)
    }

    // Helper: send a JSON-RPC request and read messages until the matching response arrives.
    // Every request of the turn goes through here, so a Stop holds for all of them: nothing is sent
    // after one, and a setup call (anything but the prompt) ends at once instead of waiting.
    #[allow(clippy::too_many_arguments)]
    async fn rpc_call<W2, R2, F2>(
        writer: &mut W2,
        reader: &mut R2,
        next_id: &mut u64,
        method: &str,
        params: Value,
        tools: ProviderToolsMode,
        live: bool,
        session_for_cancel: Option<&str>,
        active_text: &mut String,
        last_said: &mut String,
        on_event: &mut F2,
        cancel_rx: &mut watch::Receiver<bool>,
        cancelled: &mut bool,
        mut notes: Option<&mut NoteReceiver>,
    ) -> Result<Value, (Option<i64>, String)>
    where
        W2: AsyncWrite + Unpin,
        R2: AsyncBufRead + Unpin,
        F2: FnMut(ChatStreamEvent),
    {
        let stopped = || (None, "stopped".to_string());
        if *cancelled || *cancel_rx.borrow() {
            *cancelled = true;
            return Err(stopped());
        }
        let setting_up = method != "session/prompt";
        let id = send_request(writer, next_id, method, params)
            .await
            .map_err(|e| (None, e))?;
        // Requests still without an answer, each with the live note it carried.
        let mut open: Vec<(u64, Option<String>)> = vec![(id, None)];
        let mut held: Vec<String> = Vec::new();
        let mut one_at_a_time = false;

        let mut cancel_sent = false;
        // `read_until` keeps a half-read line when another branch wins; `read_line` loses it.
        let mut line = Vec::new();
        loop {
            tokio::select! {
                note = next_note(&mut notes), if !cancel_sent => {
                    match note {
                        Some(text) if one_at_a_time => held.push(text),
                        Some(text) => {
                            let params = prompt_params(session_for_cancel, &live_note(&text));
                            let id = send_request(writer, next_id, "session/prompt", params)
                                .await
                                .map_err(|e| (None, e))?;
                            open.push((id, Some(text)));
                        }
                        None => notes = None,
                    }
                }
                changed = cancel_rx.changed(), if !cancel_sent => {
                    if changed.is_ok() && *cancel_rx.borrow() {
                        cancel_sent = true;
                        *cancelled = true;
                        if setting_up {
                            return Err(stopped());
                        }
                        if let Some(sid) = session_for_cancel {
                            let note = json!({
                                "jsonrpc": "2.0",
                                "method": "session/cancel",
                                "params": { "sessionId": sid },
                            });
                            if let Ok(mut encoded) = serde_json::to_string(&note) {
                                encoded.push('\n');
                                let _ = writer.write_all(encoded.as_bytes()).await;
                                let _ = writer.flush().await;
                            }
                        }
                    }
                }
                read_res = reader.read_until(b'\n', &mut line) => {
                    let bytes = read_res.map_err(|e| (None, e.to_string()))?;
                    if bytes == 0 {
                        return Err((None, "the agent's connection closed".to_string()));
                    }
                    let parsed = serde_json::from_slice::<Value>(&line);
                    line.clear();
                    let Ok(msg) = parsed else {
                        continue;
                    };
                    let has_method = msg.get("method").and_then(Value::as_str).is_some();
                    let msg_id = msg.get("id");
                    if !has_method
                        && let Some(resp_id) = msg_id.and_then(Value::as_u64)
                        && let Some(at) = open.iter().position(|(id, _)| *id == resp_id)
                    {
                        let (_, note) = open.remove(at);
                        if let Some(err) = msg.get("error") {
                            if open.is_empty() {
                                let code = err.get("code").and_then(Value::as_i64);
                                let message = err
                                    .get("message")
                                    .and_then(Value::as_str)
                                    .unwrap_or("the agent answered with an error")
                                    .to_string();
                                return Err((code, message));
                            }
                            // Another prompt still runs: keep the refused note for when it ends.
                            if let Some(text) = note {
                                one_at_a_time = true;
                                held.push(text);
                            }
                            continue;
                        }
                        if !open.is_empty() {
                            continue;
                        }
                        if let Some(rx) = notes.as_deref_mut() {
                            while let Ok(text) = rx.try_recv() {
                                held.push(text);
                            }
                        }
                        if held.is_empty() || cancel_sent {
                            return Ok(msg.get("result").cloned().unwrap_or(Value::Null));
                        }
                        let text = std::mem::take(&mut held).join("\n\n");
                        let params = prompt_params(session_for_cancel, &live_note(&text));
                        let id = send_request(writer, next_id, "session/prompt", params)
                            .await
                            .map_err(|e| (None, e))?;
                        open.push((id, None));
                        continue;
                    }
                    if let Some(incoming_method) = msg.get("method").and_then(Value::as_str) {
                        let incoming_params = msg.get("params").cloned().unwrap_or(Value::Null);
                        if msg_id.is_none() || msg_id == Some(&Value::Null) {
                            if incoming_method == "session/update" && live {
                                let update = incoming_params.get("update").unwrap_or(&incoming_params);
                                match update.get("sessionUpdate").and_then(Value::as_str) {
                                    Some("agent_message_chunk") => {
                                        if let Some(content) = update.get("content")
                                            && content.get("type").and_then(Value::as_str) == Some("text")
                                            && let Some(chunk) = content.get("text").and_then(Value::as_str)
                                            && !chunk.is_empty()
                                        {
                                            active_text.push_str(chunk);
                                            on_event(ChatStreamEvent::Words {
                                                text: chunk.to_string(),
                                            });
                                        }
                                    }
                                    Some("agent_thought_chunk") => {
                                        on_event(ChatStreamEvent::Thinking);
                                    }
                                    Some("tool_call") => {
                                        if !active_text.trim().is_empty() {
                                            *last_said = active_text.clone();
                                            on_event(ChatStreamEvent::Said {
                                                text: active_text.clone(),
                                            });
                                        }
                                        active_text.clear();
                                        let raw_name = update
                                            .get("name")
                                            .and_then(Value::as_str)
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty());
                                        let raw_title = update
                                            .get("title")
                                            .and_then(Value::as_str)
                                            .map(str::trim)
                                            .filter(|s| !s.is_empty());
                                        let tool_name = match (raw_name, raw_title) {
                                            (Some("call_mcp_tool"), Some(title)) => {
                                                let lower = title.to_ascii_lowercase();
                                                if let Some(verb) = lower.strip_prefix("mcp tool ") {
                                                    let verb = verb.trim();
                                                    if !verb.is_empty() {
                                                        format!("mcp__kino__{verb}")
                                                    } else {
                                                        title.to_string()
                                                    }
                                                } else {
                                                    title.to_string()
                                                }
                                            }
                                            (Some(name), _) => name.to_string(),
                                            (None, Some(title)) => title.to_string(),
                                            (None, None) => update
                                                .get("kind")
                                                .and_then(Value::as_str)
                                                .unwrap_or("tool")
                                                .to_string(),
                                        };
                                        let (said, target) = acp_tool_said_and_target(update);
                                        on_event(ChatStreamEvent::Tool {
                                            name: tool_name,
                                            said,
                                            target,
                                        });
                                    }
                                    Some("tool_call_update") => {
                                        if let Some(status) =
                                            update.get("status").and_then(Value::as_str)
                                            && matches!(status, "completed" | "failed" | "error")
                                        {
                                            on_event(ChatStreamEvent::ToolDone {
                                                ok: status == "completed",
                                            });
                                        }
                                    }
                                    _ => {}
                                }
                            }
                        } else if let Some(req_id) = msg_id {
                            let response = if incoming_method == "session/request_permission" {
                                let (result, allowed) = acp_permission_answer(&incoming_params, tools);
                                let tc = incoming_params.get("toolCall").unwrap_or(&Value::Null);
                                let tool_name = tc
                                    .get("name")
                                    .or_else(|| tc.get("title"))
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool")
                                    .to_string();
                                let kind = tc
                                    .get("kind")
                                    .and_then(Value::as_str)
                                    .unwrap_or("other")
                                    .to_string();
                                on_event(ChatStreamEvent::PermissionRequest {
                                    id: req_id.to_string(),
                                    tool_name,
                                    kind,
                                    allowed,
                                });
                                json!({ "jsonrpc": "2.0", "id": req_id, "result": result })
                            } else {
                                json!({
                                    "jsonrpc": "2.0",
                                    "id": req_id,
                                    "error": {
                                        "code": ACP_METHOD_NOT_FOUND,
                                        "message": format!("kino does not offer {incoming_method}"),
                                    }
                                })
                            };
                            if let Ok(mut encoded) = serde_json::to_string(&response) {
                                encoded.push('\n');
                                let _ = writer.write_all(encoded.as_bytes()).await;
                                let _ = writer.flush().await;
                            }
                        }
                    }
                }
            }
        }
    }

    let map_err = |err: (Option<i64>, String),
                   session: Option<String>,
                   active: &mut String,
                   last: &mut String,
                   emit: &mut F,
                   was_cancelled: bool| {
        flush_said(active, last, emit);
        let signed_out = err.0 == Some(ACP_AUTH_REQUIRED) || is_signed_out_text(&err.1);
        let msg = if signed_out {
            format!(
                "{label} is not signed in. Run {} in a terminal, then try again.",
                ProviderKind::Agy.sign_in_command()
            )
        } else if was_cancelled {
            acp_stop_reason_message(label, "cancelled")
        } else {
            let trimmed: String = err.1.chars().take(200).collect();
            format!("{label} stopped: {trimmed}")
        };
        emit(ChatStreamEvent::End {
            ok: false,
            text: String::new(),
            error: Some(msg.clone()),
            signed_out,
        });
        ProviderTurnResult {
            ok: false,
            text: String::new(),
            error: Some(msg),
            session,
            signed_out,
            cancelled: was_cancelled,
        }
    };

    let init_params = json!({
        "protocolVersion": 1,
        "clientCapabilities": {
            "fs": { "readTextFile": false, "writeTextFile": false },
            "terminal": false
        },
        "clientInfo": { "name": "kino", "version": "1" }
    });
    let hello = match rpc_call(
        writer,
        reader,
        &mut next_id,
        "initialize",
        init_params,
        config.tools,
        live,
        None,
        &mut active_text,
        &mut last_said,
        &mut on_event,
        &mut cancel_rx,
        &mut cancelled,
        None,
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            return map_err(
                e,
                session_id,
                &mut active_text,
                &mut last_said,
                &mut on_event,
                cancelled,
            );
        }
    };

    let caps = hello
        .get("agentCapabilities")
        .cloned()
        .unwrap_or(Value::Null);
    let can_resume = caps
        .get("sessionCapabilities")
        .and_then(|s| s.get("resume"));
    let can_resume = acp_offers(can_resume);
    let can_load = acp_offers(caps.get("loadSession"));

    let env_entries: Vec<Value> = config
        .mcp
        .env
        .iter()
        .map(|(name, value)| json!({ "name": name, "value": value }))
        .collect();
    let mcp_servers = json!([{
        "name": ACP_SERVER_NAME,
        "command": config.mcp.command,
        "args": config.mcp.args,
        "env": env_entries,
    }]);
    let cwd_str = config.cwd.to_string_lossy().into_owned();

    let opened = if let Some(ref existing) = session_id
        && (can_resume || can_load)
    {
        let method = if can_resume {
            "session/resume"
        } else {
            "session/load"
        };
        rpc_call(
            writer,
            reader,
            &mut next_id,
            method,
            json!({ "sessionId": existing, "cwd": cwd_str, "mcpServers": mcp_servers }),
            config.tools,
            live,
            None,
            &mut active_text,
            &mut last_said,
            &mut on_event,
            &mut cancel_rx,
            &mut cancelled,
            None,
        )
        .await
    } else {
        let res = rpc_call(
            writer,
            reader,
            &mut next_id,
            "session/new",
            json!({ "cwd": cwd_str, "mcpServers": mcp_servers }),
            config.tools,
            live,
            None,
            &mut active_text,
            &mut last_said,
            &mut on_event,
            &mut cancel_rx,
            &mut cancelled,
            None,
        )
        .await;
        if let Ok(ref v) = res {
            session_id = v
                .get("sessionId")
                .and_then(Value::as_str)
                .map(ToOwned::to_owned);
        }
        res
    };

    let opened = match opened {
        Ok(v) => v,
        Err(e) => {
            return map_err(
                e,
                session_id,
                &mut active_text,
                &mut last_said,
                &mut on_event,
                cancelled,
            );
        }
    };

    let Some(active_session) = session_id.clone() else {
        let msg = format!("{label} gave no chat to work in.");
        on_event(ChatStreamEvent::End {
            ok: false,
            text: String::new(),
            error: Some(msg.clone()),
            signed_out: false,
        });
        return ProviderTurnResult {
            ok: false,
            text: String::new(),
            error: Some(msg),
            session: None,
            signed_out: false,
            cancelled,
        };
    };

    live = true;
    on_event(ChatStreamEvent::Session {
        id: active_session.clone(),
    });

    if let Some(model) = &config.model {
        let listed = opened
            .get("configOptions")
            .and_then(Value::as_array)
            .and_then(|opts| {
                opts.iter()
                    .find(|o| o.get("id").and_then(Value::as_str) == Some("model"))
            })
            .and_then(|m| m.get("options"))
            .and_then(Value::as_array)
            .is_some_and(|vals| {
                vals.iter()
                    .any(|o| o.get("value").and_then(Value::as_str) == Some(model.as_str()))
            });
        let (method, params) = if listed {
            (
                "session/set_config_option",
                json!({ "sessionId": active_session, "configId": "model", "value": model }),
            )
        } else {
            (
                "session/set_model",
                json!({ "sessionId": active_session, "modelId": model }),
            )
        };
        if let Err((_, msg)) = rpc_call(
            writer,
            reader,
            &mut next_id,
            method,
            params,
            config.tools,
            live,
            Some(&active_session),
            &mut active_text,
            &mut last_said,
            &mut on_event,
            &mut cancel_rx,
            &mut cancelled,
            None,
        )
        .await
            && !cancelled
        {
            on_event(ChatStreamEvent::Problem {
                text: format!("{label} did not take the model {model}: {msg}"),
            });
        }
    }

    // An effort level goes to the session's thinking level, only when the session lists it
    // (a model listed once per level already carries its level in the model id).
    if let Some(effort) = &config.effort
        && let Some(config_id) = acp_effort_option(&opened, effort)
    {
        let params = json!({
            "sessionId": active_session, "configId": config_id, "value": effort,
        });
        if let Err((_, msg)) = rpc_call(
            writer,
            reader,
            &mut next_id,
            "session/set_config_option",
            params,
            config.tools,
            live,
            Some(&active_session),
            &mut active_text,
            &mut last_said,
            &mut on_event,
            &mut cancel_rx,
            &mut cancelled,
            None,
        )
        .await
            && !cancelled
        {
            on_event(ChatStreamEvent::Problem {
                text: format!("{label} did not take the effort {effort}: {msg}"),
            });
        }
    }

    let answer = match rpc_call(
        writer,
        reader,
        &mut next_id,
        "session/prompt",
        prompt_params(Some(&active_session), prompt),
        config.tools,
        live,
        Some(&active_session),
        &mut active_text,
        &mut last_said,
        &mut on_event,
        &mut cancel_rx,
        &mut cancelled,
        Some(notes),
    )
    .await
    {
        Ok(v) => v,
        Err(e) => {
            return map_err(
                e,
                Some(active_session),
                &mut active_text,
                &mut last_said,
                &mut on_event,
                cancelled,
            );
        }
    };

    flush_said(&mut active_text, &mut last_said, &mut on_event);
    let reason = answer
        .get("stopReason")
        .and_then(Value::as_str)
        .unwrap_or("end_turn");
    // Some ACP agents stream upstream API failures as a warning line (`⚠ INVALID_ARGUMENT (code 400): ...`)
    // and still close the RPC with `stopReason: "end_turn"`. Treat those as failed turns so the UI
    // shows a clear error state and never auto-drains queued prompts into a broken session.
    let streamed_api_error = acp_streamed_error_banner(&last_said);
    if reason == "end_turn" && streamed_api_error.is_none() {
        on_event(ChatStreamEvent::End {
            ok: true,
            text: last_said.clone(),
            error: None,
            signed_out: false,
        });
        ProviderTurnResult {
            ok: true,
            text: last_said,
            error: None,
            session: Some(active_session),
            signed_out: false,
            cancelled: false,
        }
    } else {
        let msg = streamed_api_error.unwrap_or_else(|| acp_stop_reason_message(label, reason));
        let stopped = reason == "cancelled" || cancelled;
        on_event(ChatStreamEvent::End {
            ok: false,
            text: last_said.clone(),
            error: Some(msg.clone()),
            signed_out: false,
        });
        ProviderTurnResult {
            ok: false,
            text: last_said,
            error: Some(msg),
            session: Some(active_session),
            signed_out: false,
            cancelled: stopped,
        }
    }
}

/// Notes the person adds while a turn runs. A turn that can take them reads them from here.
pub type NoteReceiver = mpsc::UnboundedReceiver<String>;

/// The next live note, or never when this step takes none.
async fn next_note(notes: &mut Option<&mut NoteReceiver>) -> Option<String> {
    match notes {
        Some(rx) => rx.recv().await,
        None => std::future::pending().await,
    }
}

/// A note for an agent that is in the middle of its job.
pub fn live_note(text: &str) -> String {
    format!(
        "The person added this while you work:\n\n{text}\n\nKeep what is already done and the job \
         you are on. Fold this in now, then carry on until the job is finished."
    )
}

/// A note for an agent that had to be stopped and started again to hear it.
pub fn restart_note(text: &str) -> String {
    format!(
        "You were stopped in the middle of your job so you could read this from the person:\n\n\
         {text}\n\nKeep what is already done: check the project's current state, fold this in, \
         then carry on until the job is finished."
    )
}

/// Whether an ACP capability is offered: agents send either `true` or an object (`{}`).
fn acp_offers(capability: Option<&Value>) -> bool {
    capability.is_some_and(|v| v.is_object() || v.as_bool() == Some(true))
}

/// Detects an upstream API error banner streamed by `agy acp` as a plain text chunk (e.g.
/// `⚠ INVALID_ARGUMENT (code 400): Request contains an invalid argument.`) and returns a clean
/// error message for the turn.
fn acp_streamed_error_banner(text: &str) -> Option<String> {
    let trimmed = text.trim();
    let rest = trimmed.strip_prefix('\u{26A0}')?.trim();
    if rest.is_empty() {
        return None;
    }
    let upper = rest.to_ascii_uppercase();
    let looks_like_api_error = upper.contains("(CODE ")
        || upper.starts_with("INVALID_ARGUMENT")
        || upper.starts_with("RESOURCE_EXHAUSTED")
        || upper.starts_with("UNAVAILABLE")
        || upper.starts_with("INTERNAL")
        || upper.starts_with("DEADLINE_EXCEEDED")
        || upper.starts_with("PERMISSION_DENIED");
    if !looks_like_api_error {
        return None;
    }
    let short: String = rest.chars().take(180).collect();
    Some(format!(
        "Antigravity hit an API error ({short}). Send \"continue\" to pick up where it left off."
    ))
}

/// Run one turn for any supported provider using native Tokio subprocess I/O. Apps that can hear
/// the person mid-turn (`ProviderKind::hears_live_notes`) take what arrives in `notes`; what is
/// still in `notes` afterwards was not read.
pub async fn run_provider_turn<F>(
    config: &ProviderConfig,
    prompt: &str,
    mut on_event: F,
    mut cancel_rx: watch::Receiver<bool>,
    notes: &mut NoteReceiver,
) -> Result<ProviderTurnResult, AgentError>
where
    F: FnMut(ChatStreamEvent),
{
    ensure_private_dir(&config.folder)?;
    ensure_private_dir(&config.cwd)?;

    let current_env: HashMap<String, String> = std::env::vars().collect();
    let mut child_env = sanitized_agent_env(&current_env, &config.env_overrides);
    let mut effective_config = config.clone();
    apply_watches_video_env(
        &mut child_env,
        &mut effective_config.mcp.env,
        config.watches_video,
    );
    let config = &effective_config;

    if config.kind == ProviderKind::Agy {
        let mut cmd = Command::new(&config.program);
        cmd.arg("acp")
            .current_dir(&config.cwd)
            .env_clear()
            .envs(&child_env)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        let mut child = cmd.spawn().map_err(|e| {
            AgentError::Internal(format!("{} could not start: {e}", config.kind.label()))
        })?;
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| AgentError::Internal("agy acp stdin unavailable".to_string()))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| AgentError::Internal("agy acp stdout unavailable".to_string()))?;
        let mut reader = BufReader::new(stdout);
        let result = run_acp_turn_over_io(
            &mut stdin,
            &mut reader,
            config,
            prompt,
            on_event,
            cancel_rx,
            notes,
        )
        .await;
        drop(stdin);
        let _ = tokio::time::timeout(Duration::from_millis(STOP_GRACE_MS), child.wait()).await;
        let _ = child.kill().await;
        return Ok(result);
    }

    let args = match config.kind {
        ProviderKind::ClaudeCode => {
            write_claude_mcp_config(&config.folder, &config.mcp)?;
            build_claude_args(config, prompt)
        }
        ProviderKind::Codex => build_codex_args(config, prompt),
        ProviderKind::Agy => unreachable!(),
    };

    let talks = config.kind == ProviderKind::ClaudeCode && config.stream;
    let mut cmd = Command::new(&config.program);
    cmd.args(&args)
        .current_dir(&config.cwd)
        .env_clear()
        .envs(&child_env)
        .stdin(if talks { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true);

    let mut child = cmd.spawn().map_err(|e| {
        AgentError::Internal(format!("{} could not start: {e}", config.kind.label()))
    })?;
    let stdout = child
        .stdout
        .take()
        .ok_or_else(|| AgentError::Internal("provider stdout unavailable".to_string()))?;
    let stderr = child.stderr.take();

    let stderr_task = tokio::spawn(async move {
        let mut collected = String::new();
        if let Some(err_stream) = stderr {
            let mut reader = BufReader::new(err_stream);
            let mut line = String::new();
            while let Ok(n) = reader.read_line(&mut line).await {
                if n == 0 {
                    break;
                }
                collected.push_str(&line);
                if collected.len() > STDERR_LIMIT {
                    let cut = collected.ceil_char_boundary(collected.len() - STDERR_LIMIT);
                    collected.drain(..cut);
                }
                line.clear();
            }
        }
        collected
    });

    let mut parser = TurnStreamParser::new(config.kind);
    let mut reader = BufReader::new(stdout);
    // `read_until` keeps a half-read line when another branch wins; `read_line` loses it.
    let mut line = Vec::new();
    // A failed write means the app is gone: its exit code and stderr say why.
    let mut stdin = child.stdin.take().filter(|_| talks);
    if let Some(pipe) = &mut stdin {
        let _ = pipe.write_all(claude_input_line(prompt).0.as_bytes()).await;
    }
    let mut unread: Vec<String> = Vec::new();
    let mut notes_open = talks;
    let mut cancel_open = true;
    let mut session = config.session.clone();
    let mut final_text = String::new();
    let mut final_error: Option<String> = None;
    let mut final_ok = false;
    let mut signed_out = false;
    let mut cancelled = false;

    loop {
        tokio::select! {
            note = notes.recv(), if notes_open && stdin.is_some() => {
                match (note, &mut stdin) {
                    (Some(text), Some(pipe)) => {
                        let (message, id) = claude_input_line(&live_note(&text));
                        if pipe.write_all(message.as_bytes()).await.is_ok() {
                            unread.push(id);
                        }
                    }
                    _ => notes_open = false,
                }
            }
            changed = cancel_rx.changed(), if cancel_open => {
                cancel_open = changed.is_ok();
                if cancel_open && *cancel_rx.borrow() {
                    cancelled = true;
                    let _ = child.kill().await;
                    break;
                }
            }
            read_res = reader.read_until(b'\n', &mut line) => {
                match read_res {
                    Ok(0) => break,
                    Ok(_) => {
                        let text = String::from_utf8_lossy(&line).into_owned();
                        line.clear();
                        if stdin.is_some()
                            && (text.contains("\"isReplay\"") || text.contains("\"result\""))
                            && let Ok(message) = serde_json::from_str::<Value>(&text)
                        {
                            if message["isReplay"] == json!(true) {
                                unread.retain(|id| message["uuid"] != json!(id));
                            }
                            if message["type"] == json!("result") {
                                // A note that missed this answer gets its own: keep listening.
                                if message["is_error"] != json!(true) && !unread.is_empty() {
                                    continue;
                                }
                                stdin = None;
                            }
                        }
                        for event in parser.push(&text) {
                            match &event {
                                ChatStreamEvent::Session { id } => session = Some(id.clone()),
                                ChatStreamEvent::End { ok, text, error, signed_out: so } => {
                                    final_ok = *ok;
                                    final_text = text.clone();
                                    final_error = error.clone();
                                    signed_out = *so;
                                }
                                _ => {}
                            }
                            on_event(event);
                        }
                    }
                    Err(e) => {
                        final_error = Some(e.to_string());
                        break;
                    }
                }
            }
        }
    }

    let status = child.wait().await.ok();
    let exit_code = status.and_then(|s| s.code());
    let stderr_text = stderr_task.await.unwrap_or_default();

    for event in parser.finish(exit_code, &stderr_text) {
        if let ChatStreamEvent::End {
            ok,
            text,
            error,
            signed_out: so,
        } = &event
        {
            final_ok = *ok;
            final_text = text.clone();
            final_error = error.clone();
            signed_out = *so;
        }
        on_event(event);
    }

    if cancelled {
        final_ok = false;
        final_error = Some(format!("{} stopped.", config.kind.label()));
    }

    Ok(ProviderTurnResult {
        ok: final_ok,
        text: final_text,
        error: final_error,
        session,
        signed_out,
        cancelled,
    })
}

/// The id of the opened ACP session's thinking-level option, when it lists `effort`.
fn acp_effort_option(opened: &Value, effort: &str) -> Option<String> {
    opened
        .get("configOptions")?
        .as_array()?
        .iter()
        .find(|o| {
            let category = o.get("category").and_then(Value::as_str);
            let id = o.get("id").and_then(Value::as_str);
            (category == Some("thought_level") || id == Some("thought_level"))
                && o.get("options")
                    .and_then(Value::as_array)
                    .is_some_and(|vals| {
                        vals.iter()
                            .any(|v| v.get("value").and_then(Value::as_str) == Some(effort))
                    })
        })?
        .get("id")?
        .as_str()
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn test_mcp() -> McpServerSpec {
        McpServerSpec {
            command: "/usr/local/bin/kino".to_string(),
            args: vec!["mcp".to_string()],
            env: BTreeMap::from([("KINO_SESSION".to_string(), "sess123".to_string())]),
        }
    }

    fn test_config(kind: ProviderKind, folder: &Path) -> ProviderConfig {
        ProviderConfig {
            kind,
            program: PathBuf::from(kind.program()),
            cwd: folder.join("work"),
            folder: folder.to_path_buf(),
            mcp: test_mcp(),
            session: None,
            model: None,
            effort: None,
            tools: ProviderToolsMode::KinoOnly,
            stream: true,
            watches_video: false,
            env_overrides: BTreeMap::new(),
        }
    }

    #[test]
    fn claude_args_and_mcp_injection() {
        let dir = std::env::temp_dir().join(format!("kino-prov-claude-{}", uuid::Uuid::new_v4()));
        let mut cfg = test_config(ProviderKind::ClaudeCode, &dir);
        cfg.session = Some("abc-123".to_string());
        cfg.tools = ProviderToolsMode::Read;
        cfg.model = Some("sonnet".to_string());
        cfg.effort = Some("xhigh".to_string());
        let mcp_path = write_claude_mcp_config(&dir, &cfg.mcp).expect("write mcp.json");
        assert!(mcp_path.exists());
        let saved: Value =
            serde_json::from_str(&std::fs::read_to_string(&mcp_path).unwrap()).unwrap();
        assert_eq!(
            saved["mcpServers"]["kino"]["command"],
            "/usr/local/bin/kino"
        );

        let args = build_claude_args(&cfg, "Make a title card");
        // A streamed turn reads its prompt and the person's live notes from stdin.
        assert!(args.contains(&"--replay-user-messages".to_string()));
        assert!(!args.contains(&"Make a title card".to_string()));
        assert!(args.contains(&"--resume".to_string()));
        assert!(args.contains(&"abc-123".to_string()));
        assert!(args.contains(&"--strict-mcp-config".to_string()));
        assert!(args.contains(&"stream-json".to_string()));
        assert!(args.contains(&"--verbose".to_string()));
        // The chosen model reaches the launch arguments.
        let at = args.iter().position(|a| a == "--model").expect("--model");
        assert_eq!(args[at + 1], "sonnet");
        let at = args.iter().position(|a| a == "--effort").expect("--effort");
        assert_eq!(args[at + 1], "xhigh");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn model_lists_are_asked_from_the_app_and_kept_per_binary() {
        use crate::provider_models::*;
        let dir = std::env::temp_dir().join(format!("kino-prov-models-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let stub = dir.join("agy-stub");
        let write_stub = |extra: &str| {
            std::fs::write(
                &stub,
                format!(
                    "#!/bin/sh\necho 'Fetching available models...' >&2\nprintf 'neon-high\\tNeon (High)\\nneon-low\\tNeon (Low)\\norch\\tOrchestrator (Neon)\\nsonnet-low\\tSonnet (Low)\\n'\n{extra}"
                ),
            )
            .unwrap();
            let mut perms = std::fs::metadata(&stub).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&stub, perms).unwrap();
        };
        write_stub("");
        let models = ask_models(
            ProviderKind::Agy,
            &stub,
            &dir.join("work"),
            &BTreeMap::new(),
        )
        .await
        .expect("stub lists its models");
        // One model per level folds into one model with its levels (lowest first); a lone
        // level or a bracket that is not a level stays a model of its own.
        let model = |id: &str, name: &str| ProviderModel {
            id: id.into(),
            name: name.into(),
            ..Default::default()
        };
        let variant = |effort: &str, id: &str| EffortVariant {
            effort: effort.into(),
            id: id.into(),
        };
        assert_eq!(
            models.models,
            vec![
                ProviderModel {
                    efforts: vec!["low".into(), "high".into()],
                    variants: vec![variant("high", "neon-high"), variant("low", "neon-low")],
                    ..model("neon", "Neon")
                },
                model("orch", "Orchestrator (Neon)"),
                model("sonnet-low", "Sonnet (Low)"),
            ]
        );
        assert_eq!(models.default_efforts, ["low", "high"]);
        // A level picks its listed id; no level, the app's first listed one.
        let launch = |m: Option<&str>, e: Option<&str>| resolve_launch(m, e, &models);
        assert_eq!(
            launch(Some("neon"), Some("low")).model.as_deref(),
            Some("neon-low")
        );
        assert_eq!(
            launch(Some("neon"), None).model.as_deref(),
            Some("neon-high")
        );
        assert_eq!(launch(Some("neon"), Some("low")).effort, None);
        assert_eq!(launch(None, Some("high")).effort.as_deref(), Some("high"));

        // Claude Code's initialize answer and Codex's model/list, as each app's picker lists them.
        let claude = r#"{"type":"control_response","response":{"subtype":"success","request_id":"kino-models","response":{"models":[{"value":"default","displayName":"Default (recommended)","supportsEffort":true,"supportedEffortLevels":["low","high"]},{"value":"opus","displayName":"Opus 5.5","supportsEffort":true,"supportedEffortLevels":["low","medium","high","xhigh","max"]},{"value":"haiku","displayName":"Haiku 5.5","supportsEffort":false},{"value":"claude-opus-4-6","displayName":"Opus 4.6","overflow":true}]}}}"#;
        let claude = parse_claude_models(claude).unwrap();
        let named =
            |list: &[ProviderModel]| list.iter().map(|m| m.name.clone()).collect::<Vec<_>>();
        assert_eq!(named(&claude.models), ["Opus 5.5", "Haiku 5.5"]);
        assert_eq!(
            claude.models[0].efforts,
            ["low", "medium", "high", "xhigh", "max"]
        );
        assert!(claude.models[1].efforts.is_empty());
        assert_eq!(claude.default_efforts, ["low", "high"]);
        let codex = json!({ "data": [
            { "id": "a", "model": "gpt-a", "displayName": "GPT-A", "hidden": false, "isDefault": true,
              "supportedReasoningEfforts": [{ "reasoningEffort": "low" }, { "reasoningEffort": "ultra" }] },
            { "id": "b", "model": "gpt-b", "displayName": "GPT-B", "hidden": true },
        ] });
        let codex = parse_codex_models(&codex);
        assert_eq!(codex.models[0].id, "gpt-a");
        assert_eq!(codex.models.len(), 1);
        assert_eq!(codex.models[0].efforts, ["low", "ultra"]);
        assert_eq!(codex.default_efforts, ["low", "ultra"]);
        // A level the chosen model does not list is left to the app.
        let start = resolve_launch(Some("gpt-a"), Some("max"), &codex);
        assert_eq!(
            (start.model.as_deref(), start.effort),
            (Some("gpt-a"), None)
        );

        // Kept by the binary's size and modified time: an updated app is asked again.
        let key = BinaryKey::of(&stub).unwrap();
        let mut cache = ModelCache::default();
        assert!(cache.needs_refresh(ProviderKind::Agy, &key, 1_000));
        cache.put(ProviderKind::Agy, key.clone(), 1_000, models.clone());
        assert!(!cache.needs_refresh(ProviderKind::Agy, &key, 1_000 + 60));
        assert!(cache.needs_refresh(ProviderKind::Agy, &key, 1_000 + REFRESH_AFTER_SECS));
        let path = ModelCache::path_in(&dir);
        cache.save(&path).unwrap();
        assert_eq!(ModelCache::load(&path).list(ProviderKind::Agy), models);
        // A list kept before effort levels is asked again.
        let mut old = ModelCache::load(&path);
        old.entries.get_mut("agy").unwrap().version = 0;
        assert!(old.needs_refresh(ProviderKind::Agy, &key, 1_000 + 60));
        write_stub("# updated\n");
        let updated = BinaryKey::of(&stub).unwrap();
        assert_ne!(updated, key);
        assert!(cache.needs_refresh(ProviderKind::Agy, &updated, 1_000 + 60));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_saved_model_the_app_no_longer_lists_falls_back_to_default() {
        use crate::provider_models::{ProviderModel, resolve_model};
        let listed = vec![ProviderModel {
            id: "sonnet".into(),
            name: "Sonnet 5.5".into(),
            ..Default::default()
        }];
        assert_eq!(
            resolve_model(Some("sonnet"), &listed).as_deref(),
            Some("sonnet")
        );
        assert_eq!(resolve_model(Some("retired-model"), &listed), None);
        assert_eq!(resolve_model(None, &listed), None);
        assert_eq!(resolve_model(Some("sonnet"), &[]), None);
        // An ACP session takes a level only as a thinking level it lists.
        let opened = json!({ "configOptions": [
            { "id": "model", "category": "model", "options": [{ "value": "high" }] },
            { "id": "thought_level", "category": "thought_level",
              "options": [{ "value": "low" }, { "value": "high" }] },
        ] });
        assert_eq!(
            acp_effort_option(&opened, "high").as_deref(),
            Some("thought_level")
        );
        assert_eq!(acp_effort_option(&opened, "max"), None);
    }

    #[test]
    fn parse_claude_stream_events() {
        let mut parser = TurnStreamParser::new(ProviderKind::ClaudeCode);
        let chunk = concat!(
            r#"{"type":"system","subtype":"init","session_id":"s-42"}"#,
            "\n",
            r#"{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hello "}}}"#,
            "\n",
            r#"{"type":"assistant","message":{"content":[{"type":"text","text":"Hello world"},{"type":"tool_use","name":"Bash","input":{"command":"ls ~/Music","description":"Look for the song"}}]}}"#,
            "\n",
            r#"{"type":"result","subtype":"success","is_error":false,"result":"Hello world"}"#,
            "\n"
        );
        let events = parser.push(chunk);
        assert_eq!(
            events,
            vec![
                ChatStreamEvent::Session {
                    id: "s-42".to_string()
                },
                ChatStreamEvent::Words {
                    text: "Hello ".to_string()
                },
                ChatStreamEvent::Said {
                    text: "Hello world".to_string()
                },
                ChatStreamEvent::Tool {
                    name: "Bash".to_string(),
                    said: Some("Look for the song".to_string()),
                    target: Some("ls ~/Music".to_string()),
                },
                ChatStreamEvent::End {
                    ok: true,
                    text: "Hello world".to_string(),
                    error: None,
                    signed_out: false,
                }
            ]
        );
        assert!(parser.finish(Some(0), "").is_empty());
    }

    #[test]
    fn codex_args_and_stream_parser() {
        let dir = PathBuf::from("/tmp/kino-codex-test");
        let mut cfg = test_config(ProviderKind::Codex, &dir);
        cfg.model = Some("gpt-a".to_string());
        cfg.effort = Some("high".to_string());
        let args = build_codex_args(&cfg, "Add intro scene");
        assert!(args.contains(&"model_reasoning_effort=\"high\"".to_string()));
        assert_eq!(args[0], "exec");
        let at = args.iter().position(|a| a == "-m").expect("-m");
        assert_eq!(args[at + 1], "gpt-a");
        assert!(args.contains(&"--json".to_string()));
        assert!(args.contains(&"--disable".to_string()));
        assert!(args.contains(&"shell_tool".to_string()));

        let mut parser = TurnStreamParser::new(ProviderKind::Codex);
        let stream = concat!(
            r#"{"type":"thread.started","thread_id":"th-99"}"#,
            "\n",
            r#"{"type":"item.started","item":{"type":"mcp_tool_call","server":"kino","tool":"edit","arguments":{"why":"Add the title"}}}"#,
            "\n",
            r#"{"type":"item.started","item":{"type":"command_execution","command":"bash -lc 'ls ~/Downloads'"}}"#,
            "\n",
            r#"{"type":"item.completed","item":{"type":"agent_message","text":"Done editing."}}"#,
            "\n",
            r#"{"type":"turn.completed"}"#,
            "\n"
        );
        let events = parser.push(stream);
        assert_eq!(events.len(), 5);
        assert_eq!(
            events[0],
            ChatStreamEvent::Session {
                id: "th-99".to_string()
            }
        );
        assert_eq!(
            events[1],
            ChatStreamEvent::Tool {
                name: "kino.edit".to_string(),
                said: Some("Add the title".to_string()),
                target: None,
            }
        );
        assert_eq!(
            events[2],
            ChatStreamEvent::Tool {
                name: "shell".to_string(),
                said: None,
                target: Some("bash -lc 'ls ~/Downloads'".to_string()),
            }
        );
        assert_eq!(
            events[4],
            ChatStreamEvent::End {
                ok: true,
                text: "Done editing.".to_string(),
                error: None,
                signed_out: false,
            }
        );
    }

    #[test]
    fn acp_permission_allowlist_is_strict() {
        let kino_tool =
            json!({ "kind": "other", "name": "mcp_kino_app_edit", "title": "Edit scene" });
        assert!(may_run_acp_tool(
            &kino_tool,
            ProviderToolsMode::KinoOnly,
            ACP_SERVER_NAME
        ));

        let shell_spoof =
            json!({ "kind": "execute", "name": "bash", "title": "mcp_kino_app_edit" });
        assert!(!may_run_acp_tool(
            &shell_spoof,
            ProviderToolsMode::KinoOnly,
            ACP_SERVER_NAME
        ));
        assert!(!may_run_acp_tool(
            &shell_spoof,
            ProviderToolsMode::Read,
            ACP_SERVER_NAME
        ));

        let read_tool = json!({ "kind": "read", "name": "read_file", "title": "Read file" });
        assert!(!may_run_acp_tool(
            &read_tool,
            ProviderToolsMode::KinoOnly,
            ACP_SERVER_NAME
        ));
        assert!(may_run_acp_tool(
            &read_tool,
            ProviderToolsMode::Read,
            ACP_SERVER_NAME
        ));
    }

    #[tokio::test]
    async fn agy_acp_mock_jsonrpc_handshake_turn_and_permissions() {
        let (mut client_to_agent, agent_from_client) = tokio::io::duplex(16 * 1024);
        let (mut agent_to_client, client_from_agent) = tokio::io::duplex(16 * 1024);

        let mock_agent = tokio::spawn(async move {
            let mut reader = BufReader::new(agent_from_client);
            let mut line = String::new();

            // 1. initialize
            reader.read_line(&mut line).await.unwrap();
            let req: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(req["method"], "initialize");
            let resp = json!({
                "jsonrpc": "2.0",
                "id": req["id"],
                "result": {
                    "protocolVersion": 1,
                    "agentCapabilities": { "sessionCapabilities": { "resume": {} } }
                }
            });
            agent_to_client
                .write_all(format!("{resp}\n").as_bytes())
                .await
                .unwrap();

            // 2. session/new
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            let req: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(req["method"], "session/new");
            assert_eq!(req["params"]["mcpServers"][0]["name"], ACP_SERVER_NAME);
            let resp = json!({
                "jsonrpc": "2.0",
                "id": req["id"],
                "result": { "sessionId": "acp-sess-1" }
            });
            agent_to_client
                .write_all(format!("{resp}\n").as_bytes())
                .await
                .unwrap();

            // 3. session/prompt
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            let prompt_req: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(prompt_req["method"], "session/prompt");

            // A tool call shaped exactly like a captured `agy acp` 1.6.1 run_command update.
            let tool_call = json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": { "sessionId": "acp-sess-1", "update": {
                    "sessionUpdate": "tool_call", "toolCallId": "call_74047", "name": "run_command",
                    "args": { "CommandLine": "ls -la ~/Downloads ~/Music", "WaitMsBeforeAsync": 5000,
                              "toolSummary": "Look for the song" },
                    "status": "in_progress", "kind": "execute", "title": "ls -la ~/Downloads ~/Music",
                    "rawInput": { "CommandLine": "ls -la ~/Downloads ~/Music", "WaitMsBeforeAsync": 5000,
                                  "toolSummary": "Look for the song" }
                } }
            });
            agent_to_client
                .write_all(format!("{tool_call}\n").as_bytes())
                .await
                .unwrap();

            // Send streaming notification
            let chunk = json!({
                "jsonrpc": "2.0",
                "method": "session/update",
                "params": {
                    "update": {
                        "sessionUpdate": "agent_message_chunk",
                        "content": { "type": "text", "text": "Working on your scene." }
                    }
                }
            });
            agent_to_client
                .write_all(format!("{chunk}\n").as_bytes())
                .await
                .unwrap();

            // Ask permission for kino tool (should be allowed)
            let perm_ok = json!({
                "jsonrpc": "2.0",
                "id": 901,
                "method": "session/request_permission",
                "params": {
                    "toolCall": { "kind": "other", "name": "mcp_kino_app_edit" },
                    "options": [
                        { "kind": "allow_once", "optionId": "opt-allow" },
                        { "kind": "reject_once", "optionId": "opt-reject" }
                    ]
                }
            });
            agent_to_client
                .write_all(format!("{perm_ok}\n").as_bytes())
                .await
                .unwrap();
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            let ans1: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(ans1["id"], 901);
            assert_eq!(ans1["result"]["outcome"]["optionId"], "opt-allow");

            // Ask permission for shell execute (should be rejected)
            let perm_deny = json!({
                "jsonrpc": "2.0",
                "id": 902,
                "method": "session/request_permission",
                "params": {
                    "toolCall": { "kind": "execute", "name": "run_shell" },
                    "options": [
                        { "kind": "allow_once", "optionId": "opt-allow" },
                        { "kind": "reject_once", "optionId": "opt-reject" }
                    ]
                }
            });
            agent_to_client
                .write_all(format!("{perm_deny}\n").as_bytes())
                .await
                .unwrap();
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            let ans2: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(ans2["id"], 902);
            assert_eq!(ans2["result"]["outcome"]["optionId"], "opt-reject");

            // Complete turn
            let done = json!({
                "jsonrpc": "2.0",
                "id": prompt_req["id"],
                "result": { "stopReason": "end_turn" }
            });
            agent_to_client
                .write_all(format!("{done}\n").as_bytes())
                .await
                .unwrap();
        });

        let cfg = test_config(ProviderKind::Agy, Path::new("/tmp/kino-acp-test"));
        let mut client_reader = BufReader::new(client_from_agent);
        let (_tx, rx) = watch::channel(false);
        let mut seen = Vec::new();
        let result = run_acp_turn_over_io(
            &mut client_to_agent,
            &mut client_reader,
            &cfg,
            "Build intro",
            |ev| seen.push(ev),
            rx,
            &mut mpsc::unbounded_channel().1,
        )
        .await;

        mock_agent.await.unwrap();
        assert!(result.ok);
        assert_eq!(result.session.as_deref(), Some("acp-sess-1"));
        assert_eq!(result.text, "Working on your scene.");
        assert!(seen.contains(&ChatStreamEvent::Tool {
            name: "run_command".to_string(),
            said: Some("Look for the song".to_string()),
            target: Some("ls -la ~/Downloads ~/Music".to_string()),
        }));
        assert!(seen.iter().any(|e| matches!(
            e,
            ChatStreamEvent::PermissionRequest { tool_name, allowed: true, .. } if tool_name == "mcp_kino_app_edit"
        )));
        assert!(seen.iter().any(|e| matches!(
            e,
            ChatStreamEvent::PermissionRequest { tool_name, allowed: false, .. } if tool_name == "run_shell"
        )));
    }

    #[tokio::test]
    async fn stop_while_agy_starts_never_sends_the_prompt() {
        for stop_at in ["initialize", "session/new", "session/set_model"] {
            let (mut to_agent, from_client) = tokio::io::duplex(16 * 1024);
            let (mut to_client, from_agent) = tokio::io::duplex(16 * 1024);
            let (stop, rx) = watch::channel(false);
            let agent = tokio::spawn(async move {
                let mut lines = BufReader::new(from_client).lines();
                let mut methods = Vec::new();
                while let Some(line) = lines.next_line().await.unwrap() {
                    let req: Value = serde_json::from_str(&line).unwrap();
                    let method = req["method"].as_str().unwrap().to_string();
                    if method == stop_at {
                        // The person presses Stop while this call still waits for its answer.
                        stop.send(true).unwrap();
                        tokio::time::sleep(Duration::from_millis(30)).await;
                    }
                    methods.push(method);
                    let answer = json!({"id": req["id"],
                        "result": {"sessionId": "s", "stopReason": "end_turn"}});
                    let _ = to_client.write_all(format!("{answer}\n").as_bytes()).await;
                }
                methods
            });
            let mut cfg = test_config(ProviderKind::Agy, Path::new("/tmp/kino-acp-test"));
            cfg.model = Some("gemini".to_string());
            let mut reader = BufReader::new(from_agent);
            let mut events = Vec::new();
            let mut none = mpsc::unbounded_channel().1;
            let turn = run_acp_turn_over_io(
                &mut to_agent,
                &mut reader,
                &cfg,
                "Build intro",
                |event| events.push(event),
                rx,
                &mut none,
            );
            let result = tokio::time::timeout(Duration::from_secs(5), turn).await;
            let result = result.expect("the turn ended");
            drop(to_agent);
            let methods = agent.await.unwrap();
            assert_eq!(methods.last().map(String::as_str), Some(stop_at));
            assert_eq!((result.ok, result.cancelled), (false, true), "{stop_at}");
            assert_eq!(result.error.as_deref(), Some("Antigravity stopped."));
            assert!(
                !events
                    .iter()
                    .any(|e| matches!(e, ChatStreamEvent::Problem { .. })),
                "{events:?}"
            );
        }
    }

    /// One in-memory `agy acp` that works on its first prompt until a note arrives. `refuses`:
    /// it takes no second prompt while one runs.
    async fn steer_mock_agy(refuses: bool) -> (ProviderTurnResult, Vec<String>) {
        let (mut to_agent, from_client) = tokio::io::duplex(16 * 1024);
        let (mut to_client, from_agent) = tokio::io::duplex(16 * 1024);
        let (tell, mut notes) = mpsc::unbounded_channel();
        let agent = tokio::spawn(async move {
            let mut lines = BufReader::new(from_client).lines();
            let mut prompts: Vec<(Value, String)> = Vec::new();
            let mut methods = Vec::new();
            while let Some(line) = lines.next_line().await.unwrap() {
                let req: Value = serde_json::from_str(&line).unwrap();
                methods.push(req["method"].as_str().unwrap().to_string());
                let mut out = Vec::new();
                match req["method"].as_str().unwrap() {
                    "session/new" => {
                        out.push(json!({"id": req["id"], "result": {"sessionId": "s"}}))
                    }
                    "session/prompt" => {
                        let words = req["params"]["prompt"][0]["text"].as_str().unwrap();
                        prompts.push((req["id"].clone(), words.to_string()));
                        let done =
                            |id: &Value| json!({"id": id, "result": {"stopReason": "end_turn"}});
                        match (prompts.len(), refuses) {
                            (1, _) => tell.send("make it blue".to_string()).unwrap(),
                            (2, true) => {
                                out.push(json!({"id": req["id"], "error": {"code": -32603, "message": "busy"}}));
                                out.push(done(&prompts[0].0));
                            }
                            (n, _) => {
                                if !refuses {
                                    out.push(done(&prompts[0].0));
                                }
                                out.push(json!({"method": "session/update", "params": {"update": {
                                    "sessionUpdate": "agent_message_chunk",
                                    "content": {"type": "text", "text": "Blue now."}}}}));
                                out.push(done(&prompts[n - 1].0));
                            }
                        }
                    }
                    _ => out.push(json!({"id": req["id"], "result": {}})),
                }
                for message in out {
                    to_client
                        .write_all(format!("{message}\n").as_bytes())
                        .await
                        .unwrap();
                }
            }
            assert!(prompts.last().unwrap().1.contains("make it blue"));
            methods
        });
        let cfg = test_config(ProviderKind::Agy, Path::new("/tmp/kino-acp-test"));
        let (_tx, rx) = watch::channel(false);
        let mut reader = BufReader::new(from_agent);
        let turn = run_acp_turn_over_io(
            &mut to_agent,
            &mut reader,
            &cfg,
            "Build intro",
            |_| {},
            rx,
            &mut notes,
        );
        let result = tokio::time::timeout(Duration::from_secs(5), turn).await;
        drop(to_agent);
        (result.expect("the turn ended"), agent.await.unwrap())
    }

    #[tokio::test]
    async fn a_live_note_joins_the_running_agy_turn_without_a_restart() {
        for refuses in [false, true] {
            let (result, methods) = steer_mock_agy(refuses).await;
            assert!(result.ok, "refuses {refuses}: {:?}", result.error);
            assert_eq!(result.text, "Blue now.");
            assert!(!methods.contains(&"session/cancel".to_string()));
            let prompts = methods.iter().filter(|m| *m == "session/prompt").count();
            assert_eq!(prompts, if refuses { 3 } else { 2 });
        }
    }

    #[tokio::test]
    async fn a_live_note_that_missed_claudes_answer_gets_its_own() {
        let dir = std::env::temp_dir().join(format!("kino-prov-live-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut cfg = test_config(ProviderKind::ClaudeCode, &dir);
        cfg.program = dir.join("claude-stub");
        // Answers the first message before it reads the second, as when a note comes in late.
        std::fs::write(
            &cfg.program,
            r#"#!/bin/sh
read -r first; read -r second
echo '{"type":"result","subtype":"success","is_error":false,"result":"One"}'
id=$(printf '%s' "$second" | sed 's/.*"uuid":"\([^"]*\)".*/\1/')
echo "{\"type\":\"user\",\"isReplay\":true,\"uuid\":\"$id\",\"message\":{\"content\":[]}}"
echo '{"type":"result","subtype":"success","is_error":false,"result":"Two"}'
cat > /dev/null
"#,
        )
        .unwrap();
        std::fs::set_permissions(&cfg.program, std::fs::Permissions::from_mode(0o755)).unwrap();
        let (_tx, rx) = watch::channel(false);
        let (tell, mut notes) = mpsc::unbounded_channel();
        tell.send("make it blue".to_string()).unwrap();
        let turn = run_provider_turn(&cfg, "Build intro", |_| {}, rx, &mut notes);
        let result = tokio::time::timeout(Duration::from_secs(5), turn).await;
        let result = result.expect("the turn ended").expect("stub turn");
        assert_eq!((result.ok, result.text.as_str()), (true, "Two"));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn stub_claude_subprocess_streams_and_completes() {
        let dir = std::env::temp_dir().join(format!("kino-prov-subproc-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("claude-stub");
        std::fs::write(
            &script,
            concat!(
                "#!/bin/sh\n",
                r#"printf '%s\n' '{"type":"system","subtype":"init","session_id":"stub-s1"}'"#, "\n",
                r#"printf '%s\n' '{"type":"stream_event","event":{"type":"content_block_delta","delta":{"type":"text_delta","text":"Hi!"}}}'"#, "\n",
                r#"printf '%s\n' '{"type":"result","subtype":"success","is_error":false,"result":"Hi!"}'"#, "\n"
            ),
        )
        .unwrap();
        let mut perms = std::fs::metadata(&script).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&script, perms).unwrap();

        let mut cfg = test_config(ProviderKind::ClaudeCode, &dir);
        cfg.program = script;
        let (_tx, rx) = watch::channel(false);
        let mut events = Vec::new();
        let mut none = mpsc::unbounded_channel().1;
        let res = run_provider_turn(&cfg, "Say hi", |ev| events.push(ev), rx, &mut none)
            .await
            .expect("run stub turn");
        assert!(res.ok);
        assert_eq!(res.session.as_deref(), Some("stub-s1"));
        assert_eq!(res.text, "Hi!");
        assert!(
            events
                .iter()
                .any(|e| matches!(e, ChatStreamEvent::Words { text } if text == "Hi!"))
        );

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn watches_video_env_is_set_only_when_enabled() {
        let mut child = HashMap::from([("PATH".to_string(), "/usr/bin".to_string())]);
        let mut mcp = BTreeMap::new();
        apply_watches_video_env(&mut child, &mut mcp, true);
        assert_eq!(
            child
                .get(crate::types::ENV_AGENT_WATCHES_VIDEO)
                .map(String::as_str),
            Some("1")
        );
        assert_eq!(
            mcp.get(crate::types::ENV_AGENT_WATCHES_VIDEO)
                .map(String::as_str),
            Some("1")
        );
        apply_watches_video_env(&mut child, &mut mcp, false);
        assert!(!child.contains_key(crate::types::ENV_AGENT_WATCHES_VIDEO));
        assert!(!mcp.contains_key(crate::types::ENV_AGENT_WATCHES_VIDEO));
    }

    #[test]
    fn acp_streamed_error_banner_detects_upstream_api_400_and_ignores_normal_replies() {
        let err = acp_streamed_error_banner(
            "\n\u{26A0} INVALID_ARGUMENT (code 400): Request contains an invalid argument.\n",
        )
        .expect("should detect streamed API 400 banner");
        assert!(err.contains("INVALID_ARGUMENT (code 400)"));
        assert!(err.contains("continue"));
        assert!(acp_streamed_error_banner("All done! Rendered the trailer.").is_none());
        assert!(acp_streamed_error_banner("\u{26A0} Note: audio is slightly quiet.").is_none());
    }
}
