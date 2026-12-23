//! Connection discovery and verb dispatch: routes to a live `kino` HTTP server when
//! `MOTION_API_URL` or a valid `runtime.json` is reachable, or executes directly in-process
//! against `AgentService` in standalone mode.

use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;

use kino_agent::{AgentError, AgentService, CallerContext, ServiceConfig, ToolResponse, ToolVerb};
use kino_mcp::protocol::ToolBackend;
use kino_store::read_runtime_file;
use serde_json::{Map, Value, json};
use tokio::sync::broadcast;
use url::Url;

use crate::CliError;

/// Resolved HTTP server connection discovered from env or `runtime.json`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LiveConnection {
    pub base_url: String,
    pub owner_token: Option<String>,
    pub share_token: Option<String>,
    pub explicit: bool,
}

/// Default `runtime.json` location.
pub fn default_runtime_file() -> PathBuf {
    if let Ok(explicit) = std::env::var("KINO_RUNTIME_FILE")
        && !explicit.is_empty()
    {
        return PathBuf::from(explicit);
    }
    let home = std::env::var("HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    if cfg!(target_os = "macos") {
        home.join("Library")
            .join("Application Support")
            .join("kino")
            .join("runtime.json")
    } else {
        home.join(".local")
            .join("share")
            .join("kino")
            .join("runtime.json")
    }
}

/// Default workspace data directory when `--data-dir` and `KINO_DATA_DIR` are not passed.
pub fn default_data_dir() -> PathBuf {
    if let Ok(explicit) =
        std::env::var("KINO_DATA_DIR").or_else(|_| std::env::var("OPEN_MOTION_DATA_DIR"))
        && !explicit.is_empty()
    {
        return PathBuf::from(explicit);
    }
    own_data_dir()
}

/// The person's own data folder, whatever the environment asks for.
pub fn own_data_dir() -> PathBuf {
    let home = std::env::var("HOME")
        .ok()
        .filter(|s| !s.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."));
    kino_agent::setup::home_data_dir(&home)
}

/// Resolves a live server connection from `MOTION_API_URL` or `runtime.json`.
/// Returns `Ok(None)` when neither is configured so the CLI can run standalone in-process.
pub fn resolve_live_connection(
    data_dir: Option<&Path>,
) -> Result<Option<LiveConnection>, CliError> {
    if let Ok(raw_url) = std::env::var("MOTION_API_URL")
        && !raw_url.trim().is_empty()
    {
        let parsed = Url::parse(raw_url.trim())
            .map_err(|e| CliError::Usage(format!("Invalid MOTION_API_URL \"{raw_url}\": {e}")))?;
        if !matches!(parsed.scheme(), "http" | "https")
            || !parsed.username().is_empty()
            || parsed.password().is_some()
        {
            return Err(CliError::Usage(
                "MOTION_API_URL must be an HTTP(S) URL without embedded credentials.".to_string(),
            ));
        }
        let base_url = raw_url.trim().trim_end_matches('/').to_string();
        let owner_token = std::env::var("KINO_OWNER_TOKEN")
            .ok()
            .filter(|s| !s.is_empty());
        let share_token = std::env::var("KINO_SHARE_TOKEN")
            .ok()
            .filter(|s| !s.is_empty());
        return Ok(Some(LiveConnection {
            base_url,
            owner_token,
            share_token,
            explicit: true,
        }));
    }

    // If the user explicitly passed `--data-dir`, check `<data_dir>/runtime.json` only,
    // so standalone data-dir invocations do not accidentally route to a different workspace's server.
    if let Some(dir) = data_dir {
        let local_runtime = dir.join("runtime.json");
        if let Some(info) = read_runtime_file(&local_runtime) {
            return Ok(Some(LiveConnection {
                base_url: info.origin,
                owner_token: Some(info.owner_token),
                share_token: None,
                explicit: false,
            }));
        }
        return Ok(None);
    }

    // Check `<default_data_dir>/runtime.json` first (where kino.app writes it),
    // then fall back to `default_runtime_file()`.
    let default_dir_runtime = default_data_dir().join("runtime.json");
    if let Some(info) = read_runtime_file(&default_dir_runtime) {
        return Ok(Some(LiveConnection {
            base_url: info.origin,
            owner_token: Some(info.owner_token),
            share_token: None,
            explicit: false,
        }));
    }

    let runtime_path = default_runtime_file();
    if let Some(info) = read_runtime_file(&runtime_path) {
        return Ok(Some(LiveConnection {
            base_url: info.origin,
            owner_token: Some(info.owner_token),
            share_token: None,
            explicit: false,
        }));
    }

    Ok(None)
}

/// Generates a short CLI session identifier for `x-kino-session`.
pub fn cli_session_id() -> String {
    if let Ok(explicit) = std::env::var("KINO_SESSION_ID")
        && !explicit.is_empty()
    {
        return explicit;
    }
    let id = uuid::Uuid::new_v4().simple().to_string();
    format!("cli-{}", &id[..12])
}

/// Applies owner/share auth headers to a `reqwest::RequestBuilder`.
pub fn apply_auth_headers(
    mut req: reqwest::RequestBuilder,
    conn: &LiveConnection,
) -> reqwest::RequestBuilder {
    if let Some(ref share) = conn.share_token {
        req = req.header("x-kino-share", share);
    } else if let Some(ref owner) = conn.owner_token {
        req = req.header("x-kino-owner", owner);
    }
    req
}

/// Sends a single verb call over HTTP to a live kino server.
pub async fn call_live_server(
    conn: &LiveConnection,
    verb: ToolVerb,
    input: &Value,
    by_you: bool,
    session_id: &str,
) -> Result<ToolResponse, reqwest::Error> {
    let client = reqwest::Client::new();
    let url = format!("{}/api/agent/{}", conn.base_url, verb.as_str());

    let mut body_map = match input {
        Value::Object(m) => m.clone(),
        _ => Map::new(),
    };
    body_map.insert("client".to_string(), Value::String("cli".to_string()));
    if by_you {
        body_map.insert("by".to_string(), Value::String("you".to_string()));
    }

    let req = apply_auth_headers(
        client
            .post(&url)
            .header("x-kino-session", session_id)
            .json(&Value::Object(body_map)),
        conn,
    );

    let response = req.send().await?;
    let status = response.status();
    if status == reqwest::StatusCode::FORBIDDEN {
        return Ok(ToolResponse::error(
            "forbidden",
            "kino refused: this connection is not the project owner. Use the owner link or the desktop app's agent connection.",
        ));
    }
    if !status.is_success() {
        let text = response.text().await.unwrap_or_default();
        let snippet: String = text.chars().take(500).collect();
        return Ok(ToolResponse::error(
            "http_error",
            format!("kino answered {}: {snippet}", status.as_u16()),
        ));
    }

    let raw: Value = response.json().await?;
    Ok(parse_http_tool_response(raw))
}

/// Converts a JSON response body from `/api/agent/<verb>` (either Rust `ToolResponse` or legacy
/// JS `{ text, data, isError }`) into a unified `ToolResponse`.
pub fn parse_http_tool_response(raw: Value) -> ToolResponse {
    if let Ok(typed) = serde_json::from_value::<ToolResponse>(raw.clone()) {
        return typed;
    }
    let is_error = raw.get("isError").and_then(Value::as_bool).unwrap_or(false);
    let ok = raw.get("ok").and_then(Value::as_bool).unwrap_or(!is_error);
    let text = raw
        .get("text")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_string();
    let data = raw.get("data").cloned().unwrap_or(Value::Null);
    let next = raw.get("next").and_then(Value::as_str).map(str::to_string);
    let error_code = raw
        .get("errorCode")
        .or_else(|| raw.get("error"))
        .and_then(Value::as_str)
        .map(str::to_string);
    let exit_code = raw
        .get("exitCode")
        .and_then(Value::as_i64)
        .map(|n| n as i32)
        .unwrap_or(if ok { 0 } else { 1 });

    ToolResponse {
        ok,
        data,
        text,
        next,
        error_code,
        exit_code,
        events: Vec::new(),
    }
}

/// Builds a `CallerContext` for a CLI verb invocation.
pub fn build_caller_context(
    project: Option<String>,
    by_you: bool,
    session_id: String,
) -> CallerContext {
    let mut ctx = CallerContext::for_channel("cli");
    ctx.client = Some("cli".to_string());
    ctx.session_id = Some(session_id);
    ctx.project_id = project;
    ctx.cwd = std::env::current_dir()
        .ok()
        .map(|p| p.to_string_lossy().into_owned());
    if by_you {
        ctx.agent_name = Some("you".to_string());
    }
    if let Ok(meter) = std::env::var("KINO_METER_FILE")
        && !meter.is_empty()
    {
        ctx.meter_file = Some(PathBuf::from(meter));
    }
    ctx
}

/// Dispatches a verb call directly through an in-process `AgentService`, converting `AgentError`
/// cleanly into a structured `ToolResponse` envelope.
pub async fn dispatch_in_process(
    service: &AgentService,
    verb: ToolVerb,
    input: Value,
    caller: CallerContext,
) -> ToolResponse {
    match service.call(verb, input, caller).await {
        Ok(reply) => reply,
        Err(err) => err.into_response(),
    }
}

/// Dispatches a verb through a live server when available, falling back to an in-process
/// `AgentService` opened at `data_dir` when running standalone.
pub async fn dispatch_verb(
    verb: ToolVerb,
    mut input: Value,
    project: Option<String>,
    by_you: bool,
    data_dir_opt: Option<&Path>,
) -> Result<ToolResponse, CliError> {
    // CLI `look` and `library`, and the pictures of a filmed page, are paths instead of inline blobs.
    if (matches!(verb, ToolVerb::Look | ToolVerb::Library) || input["action"] == "record")
        && let Value::Object(ref mut map) = input
    {
        map.entry("inline".to_string())
            .or_insert(Value::Bool(false));
    }

    let session_id = cli_session_id();

    if let Some(conn) = resolve_live_connection(data_dir_opt)? {
        match call_live_server(&conn, verb, &input, by_you, &session_id).await {
            Ok(mut reply) => {
                // `kino notes ask id=T7` waits until the person answers while status == "waiting".
                while verb == ToolVerb::Notes
                    && input.get("action").and_then(Value::as_str) == Some("ask")
                    && input.get("id").is_some()
                    && input.get("pick").is_none()
                    && reply.ok
                    && reply.data.get("status").and_then(Value::as_str) == Some("waiting")
                {
                    match call_live_server(&conn, verb, &input, by_you, &session_id).await {
                        Ok(next_reply) => reply = next_reply,
                        Err(_) => break,
                    }
                }
                return Ok(reply);
            }
            Err(err) if conn.explicit => {
                return Ok(ToolResponse::error(
                    "not_running",
                    format!(
                        "kino is not running at {} ({err}). Start kino with `kino serve` or open the kino app, then try again.",
                        conn.base_url
                    ),
                )
                .with_exit_code(1));
            }
            Err(_) => {
                // Non-explicit runtime.json was stale or unreachable: fall through to standalone in-process service.
            }
        }
    }

    // A render typed in a terminal waits for its file, unless the call says wait:false: the job
    // then goes on in its own process.
    if verb == ToolVerb::Render
        && let Value::Object(ref mut map) = input
    {
        map.entry("wait").or_insert(Value::Bool(true));
    }
    let data_dir = data_dir_opt
        .map(Path::to_path_buf)
        .unwrap_or_else(default_data_dir);
    kino_agent::background::ends_with_the_call();
    let service = AgentService::open(ServiceConfig::new(data_dir))?;
    let caller = build_caller_context(project, by_you, session_id);
    let answer = dispatch_in_process(&service, verb, input, caller).await;
    kino_agent::background::settled().await;
    Ok(answer)
}

/// Checks whether a live server responds to `/api/health`.
pub async fn probe_server_health(conn: &LiveConnection) -> bool {
    let client = match reqwest::Client::builder()
        .timeout(std::time::Duration::from_secs(2))
        .build()
    {
        Ok(c) => c,
        Err(_) => return false,
    };
    let url = format!("{}/api/health", conn.base_url);
    match apply_auth_headers(client.get(url), conn).send().await {
        Ok(resp) => resp.status().is_success(),
        Err(_) => false,
    }
}

/// Helper to build a JSON envelope representing a standalone error for non-verb failures.
pub fn error_json(code: &str, message: &str) -> Value {
    json!({
        "ok": false,
        "error": code,
        "reason": message,
    })
}

/// Sends a single MCP tool call over HTTP to a running kino desktop/local server, preserving the
/// full `CallerContext` so the live app sees presence, `why` lines, tool steps, and project edits
/// immediately.
pub async fn call_live_mcp_server(
    client: &reqwest::Client,
    conn: &LiveConnection,
    verb: ToolVerb,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, reqwest::Error> {
    let url = format!("{}/api/agent/{}", conn.base_url, verb.as_str());
    let mut req = apply_auth_headers(client.post(&url), conn)
        .header("x-kino-channel", caller.channel.as_str());
    if let Some(ref sid) = caller.session_id {
        req = req.header("x-kino-session", sid);
    }
    if let Some(ref c) = caller.client {
        req = req.header("x-kino-client", c);
    }
    if let Some(ref aid) = caller.agent_id {
        req = req.header("x-kino-agent", aid);
    }
    if let Some(ref name) = caller.agent_name {
        req = req.header("x-kino-agent-name", name);
    }
    if let Some(ref cwd) = caller.cwd {
        req = req.header("x-kino-cwd", cwd);
    }

    let response = req.json(input).send().await?;
    let status = response.status();
    if status == reqwest::StatusCode::FORBIDDEN {
        return Ok(ToolResponse::error(
            "forbidden",
            "kino refused: this connection is not the project owner. Use the owner link or the desktop app's agent connection.",
        ));
    }
    let body_text = response.text().await.unwrap_or_default();
    if let Ok(raw) = serde_json::from_str::<Value>(&body_text) {
        if status.is_success() {
            return Ok(parse_http_tool_response(raw));
        }
        let code = raw
            .get("code")
            .or_else(|| raw.get("errorCode"))
            .or_else(|| raw.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("http_error");
        let msg = raw
            .get("message")
            .or_else(|| raw.get("text"))
            .or_else(|| raw.get("error"))
            .and_then(Value::as_str)
            .unwrap_or("request failed");
        return Ok(ToolResponse::error(code, msg));
    }
    let snippet: String = body_text.chars().take(500).collect();
    Ok(ToolResponse::error(
        "http_error",
        format!("kino answered {}: {snippet}", status.as_u16()),
    ))
}

/// MCP [`ToolBackend`] that forwards calls to the live kino desktop app server when reachable
/// (discovered from explicit `--url`, `MOTION_API_URL`, or `<data_dir>/runtime.json`) and falls
/// back to the local in-process [`AgentService`] when running standalone without the desktop app.
pub struct LiveOrLocalToolBackend {
    local: Arc<AgentService>,
    data_dir: PathBuf,
    explicit_conn: Option<LiveConnection>,
    http: reqwest::Client,
}

impl LiveOrLocalToolBackend {
    pub fn new(
        local: Arc<AgentService>,
        data_dir: PathBuf,
        base_url: Option<String>,
        token: Option<String>,
    ) -> Self {
        let explicit_conn = base_url
            .map(|u| u.trim().trim_end_matches('/').to_string())
            .filter(|u| !u.is_empty())
            .map(|base_url| LiveConnection {
                base_url,
                owner_token: token.filter(|t| !t.is_empty()),
                share_token: None,
                explicit: true,
            });
        Self {
            local,
            data_dir,
            explicit_conn,
            http: reqwest::Client::new(),
        }
    }

    fn resolve_conn(&self) -> Option<LiveConnection> {
        if let Some(ref conn) = self.explicit_conn {
            return Some(conn.clone());
        }
        resolve_live_connection(Some(&self.data_dir)).ok().flatten()
    }
}

impl ToolBackend for LiveOrLocalToolBackend {
    fn call(
        &self,
        verb: ToolVerb,
        input: Value,
        caller: CallerContext,
    ) -> Pin<Box<dyn Future<Output = Result<ToolResponse, AgentError>> + Send + '_>> {
        Box::pin(async move {
            if let Some(conn) = self.resolve_conn() {
                match call_live_mcp_server(&self.http, &conn, verb, &input, &caller).await {
                    Ok(resp) => return Ok(resp),
                    Err(err) if conn.explicit => {
                        return Ok(ToolResponse::error(
                            "not_running",
                            format!(
                                "kino is not running at {} ({err}). Start kino or open the kino app, then try again.",
                                conn.base_url
                            ),
                        ));
                    }
                    Err(_) => {
                        // Stale or unreachable runtime.json: fall back to in-process AgentService.
                    }
                }
            }
            self.local.call(verb, input, caller).await
        })
    }

    fn subscribe_events(&self) -> broadcast::Receiver<Value> {
        self.local.subscribe_events()
    }

    // The same saved state the running app writes.
    fn answered(&self, waits: &Value) -> Option<String> {
        ToolBackend::answered(self.local.as_ref(), waits)
    }
}
