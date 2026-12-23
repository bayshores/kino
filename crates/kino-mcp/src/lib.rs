//! `kino-mcp`: custom JSON-RPC 2.0 stdio Model Context Protocol (MCP) server exposing the ten
//! kino tools (`status`, `edit`, `check`, `look`, `inspect`, `render`, `library`, `history`,
//! `notes`, `project`), optional MCP Apps `ui://kino/preview` + `render_preview`, `x-kino-tools`
//! hot reload, `claude/channel` push notifications, parent-PID agent session resolution, and
//! `KINO_METER_FILE` JSONL telemetry.

pub mod preview;
pub mod protocol;
pub mod session;
pub mod tools;

use std::sync::Arc;

use kino_agent::{AgentService, ToolVerb};
use serde::{Deserialize, Serialize};
use thiserror::Error;
use tokio::io::{AsyncRead, AsyncWrite};

pub use preview::{
    APP_LINK, MCP_APPS_EXTENSION_ID, PREVIEW_MAX_CHARS, PREVIEW_META_KEY, PREVIEW_MIME,
    PREVIEW_TOOL, PREVIEW_URI, PreviewMeta, PreviewRegistry, VIDEO_MAX_BYTES, client_shows_apps,
    preview_page,
};
pub use protocol::{ProtocolOptions, ToolBackend, serve_stream};
pub use session::{
    MeterImage, MeterRecord, MeterRecorder, ResolvedSession, resolve_current_session,
    resolve_session_from_table,
};
pub use tools::{
    AGENT_INSTRUCTIONS, ALWAYS_LOAD_TOOLS, CHANNEL_INSTRUCTIONS, INSTRUCTIONS_CHAR_LIMIT, JsonNode,
    KEEP_UNKNOWN_KEYS_TOOLS, LIBRARY_TOPICS, LOOK_MODES, NOTES_ACTIONS, RECONNECT_LINE,
    RELOADED_LINE, SEARCH_KINDS, SchemaValidationError, TOOL_LIST_TOKEN_BUDGET, ToolBudgetReport,
    ToolListSnapshot, compact_schema, compact_tool, default_agent_tools, measure_tool_definitions,
    render_preview_tool, schema_refusal, tool_keeps_unknown_keys, tools_hash, validate_tool_input,
};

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
    channels: bool,
    meter: MeterRecorder,
    session: ResolvedSession,
    home_override: Option<String>,
}

impl McpServer {
    /// Construct an MCP server backed by `service` and `config`.
    pub fn new(service: Arc<AgentService>, config: McpServerConfig) -> Self {
        let channels = service.dashboard_state().settings().channels;
        let session = resolve_current_session();
        let meter = MeterRecorder::from_env();
        Self {
            service,
            config,
            channels,
            meter,
            session,
            home_override: None,
        }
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

    /// Enable or disable `notifications/claude/channel` dashboard push notifications.
    pub fn with_channels(mut self, channels: bool) -> Self {
        self.channels = channels;
        self
    }

    /// Override the JSONL telemetry meter recorder (defaults to `KINO_METER_FILE`).
    pub fn with_meter(mut self, meter: MeterRecorder) -> Self {
        self.meter = meter;
        self
    }

    /// Override the resolved parent-PID agent session.
    pub fn with_session(mut self, session: ResolvedSession) -> Self {
        self.session = session;
        self
    }

    /// Override `$HOME` used for `~` expansion on `render.out` and `project.options.out`.
    pub fn with_home_override(mut self, home: Option<String>) -> Self {
        self.home_override = home;
        self
    }

    /// Build [`ProtocolOptions`] from this server handle.
    pub fn protocol_options(&self) -> ProtocolOptions {
        ProtocolOptions {
            channels: self.channels,
            client_name_override: self.config.client_name.clone(),
            session: self.session.clone(),
            meter: self.meter.clone(),
            home_override: self.home_override.clone(),
        }
    }

    /// Serve JSON-RPC 2.0 MCP traffic over an arbitrary async reader/writer pair.
    pub async fn serve<R, W>(&self, reader: R, writer: W) -> Result<(), McpError>
    where
        R: AsyncRead + Unpin + Send,
        W: AsyncWrite + Unpin + Send,
    {
        let backend: Arc<dyn ToolBackend> = self.service.clone();
        self.serve_with_backend(reader, writer, backend).await
    }

    /// Serve JSON-RPC 2.0 MCP traffic using a custom [`ToolBackend`] (for example, one that
    /// forwards calls to a running desktop app server so live presence and events stay in sync).
    pub async fn serve_with_backend<R, W>(
        &self,
        reader: R,
        writer: W,
        backend: Arc<dyn ToolBackend>,
    ) -> Result<(), McpError>
    where
        R: AsyncRead + Unpin + Send,
        W: AsyncWrite + Unpin + Send,
    {
        serve_stream(reader, writer, backend, self.protocol_options()).await
    }
}

/// Run the MCP server over stdio (`stdin` / `stdout`) until EOF or shutdown.
pub async fn run_stdio(
    service: Arc<AgentService>,
    config: McpServerConfig,
) -> Result<(), McpError> {
    let server = McpServer::new(service, config);
    server.serve(tokio::io::stdin(), tokio::io::stdout()).await
}

/// Run the MCP server over stdio using a custom [`ToolBackend`].
pub async fn run_stdio_with_backend(
    service: Arc<AgentService>,
    backend: Arc<dyn ToolBackend>,
    config: McpServerConfig,
) -> Result<(), McpError> {
    let server = McpServer::new(service, config);
    server
        .serve_with_backend(tokio::io::stdin(), tokio::io::stdout(), backend)
        .await
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::future::Future;
    use std::path::PathBuf;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};

    use kino_agent::{
        AgentError, AgentService, CallerContext, ServiceConfig, ToolResponse, ToolVerb,
    };
    use serde_json::{Value, json};
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
    use tokio::sync::broadcast;
    use uuid::Uuid;

    use super::*;
    use crate::session::{
        claude_image_size, estimate_image_tokens, estimate_text_tokens, named_session,
        parse_process_table, png_size, process_chain,
    };

    const TINY_PNG_B64: &str = "iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==";

    struct TempDir(PathBuf);

    impl TempDir {
        fn new(prefix: &str) -> Self {
            let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
            std::fs::create_dir_all(&dir).expect("create temp dir");
            Self(dir)
        }
        fn path(&self) -> &std::path::Path {
            &self.0
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[derive(Debug, Clone)]
    struct RecordedCall {
        verb: ToolVerb,
        input: Value,
        caller: CallerContext,
    }

    struct FakeBackend {
        calls: Mutex<Vec<RecordedCall>>,
        replies: Mutex<HashMap<ToolVerb, Result<ToolResponse, String>>>,
        events: broadcast::Sender<Value>,
        remote_hash: Mutex<Option<String>>,
        remote_tools: Mutex<Option<Result<ToolListSnapshot, String>>>,
        channel_acks: Mutex<Vec<(String, String)>>,
    }

    impl FakeBackend {
        fn new() -> Self {
            let (events, _) = broadcast::channel(64);
            Self {
                calls: Mutex::new(Vec::new()),
                replies: Mutex::new(HashMap::new()),
                events,
                remote_hash: Mutex::new(None),
                remote_tools: Mutex::new(None),
                channel_acks: Mutex::new(Vec::new()),
            }
        }

        fn set_reply(&self, verb: ToolVerb, resp: ToolResponse) {
            self.replies.lock().unwrap().insert(verb, Ok(resp));
        }

        fn set_error(&self, verb: ToolVerb, message: &str) {
            self.replies
                .lock()
                .unwrap()
                .insert(verb, Err(message.to_string()));
        }

        fn set_remote_tools(
            &self,
            hash: Option<String>,
            snapshot: Option<Result<ToolListSnapshot, String>>,
        ) {
            *self.remote_hash.lock().unwrap() = hash;
            *self.remote_tools.lock().unwrap() = snapshot;
        }

        fn calls(&self) -> Vec<RecordedCall> {
            self.calls.lock().unwrap().clone()
        }

        fn channel_acks(&self) -> Vec<(String, String)> {
            self.channel_acks.lock().unwrap().clone()
        }
    }

    impl ToolBackend for FakeBackend {
        fn call(
            &self,
            verb: ToolVerb,
            input: Value,
            caller: CallerContext,
        ) -> Pin<Box<dyn Future<Output = Result<ToolResponse, AgentError>> + Send + '_>> {
            self.calls.lock().unwrap().push(RecordedCall {
                verb,
                input,
                caller,
            });
            let outcome = self.replies.lock().unwrap().get(&verb).cloned();
            Box::pin(async move {
                match outcome {
                    Some(Ok(resp)) => Ok(resp),
                    Some(Err(msg)) => Err(AgentError::Internal(msg)),
                    None => Ok(ToolResponse::ok(json!({}), format!("{} ok", verb.as_str()))),
                }
            })
        }

        fn subscribe_events(&self) -> broadcast::Receiver<Value> {
            self.events.subscribe()
        }

        fn remote_tools_hash(&self) -> Option<String> {
            self.remote_hash.lock().unwrap().clone()
        }

        fn fetch_remote_tools(
            &self,
        ) -> Pin<Box<dyn Future<Output = Result<ToolListSnapshot, McpError>> + Send + '_>> {
            let snap = self.remote_tools.lock().unwrap().clone();
            Box::pin(async move {
                match snap {
                    Some(Ok(list)) => Ok(list),
                    Some(Err(msg)) => Err(McpError::Protocol(msg)),
                    None => Err(McpError::Protocol("no remote list".to_string())),
                }
            })
        }

        fn mark_channel_sent(
            &self,
            project_id: &str,
            note_id: &str,
        ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
            self.channel_acks
                .lock()
                .unwrap()
                .push((project_id.to_string(), note_id.to_string()));
            Box::pin(async {})
        }
    }

    struct TestClient {
        writer: DuplexStream,
        reader: tokio::io::Lines<BufReader<DuplexStream>>,
        next_id: i64,
    }

    impl TestClient {
        fn spawn(
            backend: Arc<dyn ToolBackend>,
            options: ProtocolOptions,
        ) -> (Self, tokio::task::JoinHandle<Result<(), McpError>>) {
            let (client_to_server, server_from_client) = tokio::io::duplex(64 * 1024);
            let (server_to_client, client_from_server) = tokio::io::duplex(64 * 1024);
            let handle = tokio::spawn(async move {
                serve_stream(server_from_client, server_to_client, backend, options).await
            });
            let client = Self {
                writer: client_to_server,
                reader: BufReader::new(client_from_server).lines(),
                next_id: 1,
            };
            (client, handle)
        }

        async fn send_raw(&mut self, line: &str) {
            self.writer.write_all(line.as_bytes()).await.unwrap();
            self.writer.write_all(b"\n").await.unwrap();
            self.writer.flush().await.unwrap();
        }

        async fn notify(&mut self, method: &str, params: Option<Value>) {
            let msg = match params {
                Some(p) => json!({ "jsonrpc": "2.0", "method": method, "params": p }),
                None => json!({ "jsonrpc": "2.0", "method": method }),
            };
            self.send_raw(&msg.to_string()).await;
        }

        async fn request(&mut self, method: &str, params: Value) -> (i64, Value) {
            let id = self.next_id;
            self.next_id += 1;
            let msg = json!({ "jsonrpc": "2.0", "id": id, "method": method, "params": params });
            self.send_raw(&msg.to_string()).await;
            let line = self.read_line().await;
            (
                id,
                serde_json::from_str(&line).expect("valid json-rpc response"),
            )
        }

        async fn read_line(&mut self) -> String {
            tokio::time::timeout(std::time::Duration::from_secs(5), self.reader.next_line())
                .await
                .expect("timed out waiting for MCP server line")
                .expect("read error")
                .expect("unexpected EOF from MCP server")
        }

        async fn read_json(&mut self) -> Value {
            let line = self.read_line().await;
            serde_json::from_str(&line).expect("valid json line")
        }

        async fn shutdown(self, handle: tokio::task::JoinHandle<Result<(), McpError>>) {
            drop(self.writer);
            let res = tokio::time::timeout(std::time::Duration::from_secs(5), handle)
                .await
                .expect("server shutdown timeout")
                .expect("server task join error");
            assert!(res.is_ok(), "server returned error: {res:?}");
        }
    }

    fn default_options() -> ProtocolOptions {
        ProtocolOptions {
            channels: false,
            client_name_override: None,
            session: ResolvedSession {
                session_id: "agent-4242".to_string(),
                client_name: Some("claude-code".to_string()),
                parent_pid: Some(4242),
                parent_program: Some("claude".to_string()),
            },
            meter: MeterRecorder::disabled(),
            home_override: Some("/fake-home/someone".to_string()),
        }
    }

    #[tokio::test]
    async fn initialize_and_tools_list_return_exact_ten_tools_within_budget() {
        let backend = Arc::new(FakeBackend::new());
        let (mut client, handle) = TestClient::spawn(backend, default_options());

        let (id, init) = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-03-26",
                    "clientInfo": { "name": "claude-code", "version": "1.0.0" },
                    "capabilities": {}
                }),
            )
            .await;
        assert_eq!(init["id"], id);
        assert_eq!(init["result"]["serverInfo"]["name"], "kino");
        assert!(init["result"]["capabilities"]["experimental"].is_null());
        let instructions = init["result"]["instructions"].as_str().unwrap();
        assert!(instructions.chars().count() <= INSTRUCTIONS_CHAR_LIMIT);

        client.notify("notifications/initialized", None).await;

        let (_, ping) = client.request("ping", json!({})).await;
        assert_eq!(ping["result"], json!({}));

        let list_id = client.next_id;
        client.next_id += 1;
        client
            .send_raw(
                &json!({ "jsonrpc": "2.0", "id": list_id, "method": "tools/list", "params": {} })
                    .to_string(),
            )
            .await;
        let raw_line = client.read_line().await;

        // Verify exact compactTool key ordering directly on the wire bytes!
        assert!(raw_line.contains(r#"{"name":"status","title":"Read the project","description":"#));
        assert!(raw_line.contains(
            r#""annotations":{"readOnlyHint":true,"destructiveHint":false,"idempotentHint":true,"openWorldHint":false},"_meta":{"anthropic/alwaysLoad":true}"#
        ));

        let resp: Value = serde_json::from_str(&raw_line).unwrap();
        let tools = resp["result"]["tools"].as_array().unwrap();
        let names: Vec<&str> = tools.iter().map(|t| t["name"].as_str().unwrap()).collect();
        assert_eq!(
            names,
            vec![
                "status", "edit", "check", "look", "inspect", "render", "library", "history",
                "notes", "project"
            ]
        );

        let always_load: Vec<&str> = tools
            .iter()
            .filter(|t| t["_meta"]["anthropic/alwaysLoad"] == json!(true))
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(always_load, vec!["status", "edit", "check", "look"]);

        let read_only: Vec<&str> = tools
            .iter()
            .filter(|t| t["annotations"]["readOnlyHint"] == json!(true))
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(read_only, vec!["status", "look", "inspect", "library"]);

        let destructive: Vec<&str> = tools
            .iter()
            .filter(|t| t["annotations"]["destructiveHint"] == json!(true))
            .map(|t| t["name"].as_str().unwrap())
            .collect();
        assert_eq!(destructive, vec!["render", "project"]);

        // Wire token budget check
        let report = measure_tool_definitions(&default_agent_tools());
        assert!(report.definition_tokens <= TOOL_LIST_TOKEN_BUDGET);

        // Plain client cannot invoke app-only `render_preview`.
        let (_, refused) = client
            .request(
                "tools/call",
                json!({ "name": PREVIEW_TOOL, "arguments": { "id": "abc" } }),
            )
            .await;
        assert_eq!(refused["result"]["isError"], true);
        assert!(
            refused["result"]["content"][0]["text"]
                .as_str()
                .unwrap()
                .contains("not found")
        );

        client.shutdown(handle).await;
    }

    #[tokio::test]
    async fn mcp_apps_client_gets_render_preview_and_embedded_ui_resource() {
        let tmp = TempDir::new("kino-mcp-preview");
        let mp4_path = tmp.path().join("Launch draft.mp4");
        // Small fake MP4 payload (< VIDEO_MAX_BYTES) to exercise the direct small-file preview path.
        let fake_mp4 = b"\x00\x00\x00\x18ftypmp42\x00\x00\x00\x00mp42isom\x00\x00\x00\x08free";
        std::fs::write(&mp4_path, fake_mp4).unwrap();

        let backend = Arc::new(FakeBackend::new());
        backend.set_reply(
            ToolVerb::Render,
            ToolResponse::ok(
                json!({
                    "job": "r1",
                    "status": "done",
                    "path": mp4_path.to_string_lossy(),
                    "duration": 12.345,
                    "size": 4_200_000
                }),
                "r1 done: final mp4 1920x1080",
            ),
        );

        let (mut client, handle) = TestClient::spawn(backend, default_options());

        let (_, init) = client
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-03-26",
                    "clientInfo": { "name": "claude-desktop", "version": "1.0" },
                    "capabilities": {
                        "extensions": {
                            "io.modelcontextprotocol/ui": {
                                "mimeTypes": [PREVIEW_MIME]
                            }
                        }
                    }
                }),
            )
            .await;
        assert_eq!(init["result"]["serverInfo"]["name"], "kino");

        // `notifications/initialized` activates `render_preview` and sends `tools/list_changed`.
        client.notify("notifications/initialized", None).await;
        let notif = client.read_json().await;
        assert_eq!(notif["method"], "notifications/tools/list_changed");

        let (_, list) = client.request("tools/list", json!({})).await;
        let tools = list["result"]["tools"].as_array().unwrap();
        assert_eq!(tools.len(), 11);
        assert_eq!(tools[10]["name"], PREVIEW_TOOL);
        assert_eq!(
            tools[10]["_meta"]["ui"],
            json!({ "resourceUri": PREVIEW_URI, "visibility": ["app"] })
        );

        // `resources/list` and `resources/read ui://kino/preview`
        let (_, res_list) = client.request("resources/list", json!({})).await;
        assert_eq!(res_list["result"]["resources"][0]["uri"], PREVIEW_URI);
        assert_eq!(res_list["result"]["resources"][0]["mimeType"], PREVIEW_MIME);

        let (_, res_read) = client
            .request("resources/read", json!({ "uri": PREVIEW_URI }))
            .await;
        let page = &res_read["result"]["contents"][0];
        assert_eq!(page["uri"], PREVIEW_URI);
        assert_eq!(page["mimeType"], PREVIEW_MIME);
        let html = page["text"].as_str().unwrap();
        assert!(html.contains("globalThis.ExtApps = { App }"));
        assert!(!html.contains("__EXT_APPS_BUNDLE__"));
        assert!(!html.contains("http://") && !html.contains("https://"));

        // `render` attaches `_meta["kino/preview"]` with compact facts and opaque preview id.
        let (_, rendered) = client
            .request(
                "tools/call",
                json!({ "name": "render", "arguments": { "action": "wait", "job": "r1" } }),
            )
            .await;
        assert!(rendered["result"]["isError"].is_null());
        let meta = &rendered["result"]["_meta"][PREVIEW_META_KEY];
        assert_eq!(meta["name"], "Launch draft.mp4");
        assert_eq!(meta["duration"], 12.35);
        assert_eq!(meta["bytes"], 4_200_000);
        assert_eq!(meta["link"], APP_LINK);
        let preview_id = meta["id"].as_str().unwrap().to_string();
        assert_eq!(preview_id.len(), 12);

        // App-only `render_preview` serves base64 video within PREVIEW_MAX_CHARS.
        let (_, vid) = client
            .request(
                "tools/call",
                json!({ "name": PREVIEW_TOOL, "arguments": { "id": preview_id } }),
            )
            .await;
        assert!(vid["result"]["isError"].is_null());
        let data_uri = vid["result"]["content"][0]["text"].as_str().unwrap();
        assert!(data_uri.starts_with("data:video/mp4;base64,"));
        assert!(vid["result"].to_string().len() <= PREVIEW_MAX_CHARS);

        // Made-up IDs and file paths are always refused.
        for bad_id in ["0123456789ab", "/etc/hosts", "../Launch draft.mp4"] {
            let (_, denied) = client
                .request(
                    "tools/call",
                    json!({ "name": PREVIEW_TOOL, "arguments": { "id": bad_id } }),
                )
                .await;
            assert_eq!(denied["result"]["isError"], true);
            assert!(
                denied["result"]["content"][0]["text"]
                    .as_str()
                    .unwrap()
                    .starts_with("Unknown preview id")
            );
        }

        client.shutdown(handle).await;
    }

    #[tokio::test]
    async fn tools_call_validates_schema_passes_unknown_keys_expands_home_and_returns_images() {
        let backend = Arc::new(FakeBackend::new());
        backend.set_reply(
            ToolVerb::Look,
            ToolResponse::ok(
                json!({
                    "images": [
                        { "path": "/tmp/sheet.png", "mime": "image/png", "data": TINY_PNG_B64 },
                        { "path": "/tmp/saved-only.png", "mime": "image/png" }
                    ]
                }),
                "sheet s1 · 12 frames",
            ),
        );
        backend.set_error(ToolVerb::Check, "unknown project \"dmo\"");

        let (mut client, handle) = TestClient::spawn(backend.clone(), default_options());
        let _ = client
            .request(
                "initialize",
                json!({ "clientInfo": { "name": "codex", "version": "1.0" }, "capabilities": {} }),
            )
            .await;

        // Bad enum value -> schemaRefusal, never hits backend.
        let (_, bad_mode) = client
            .request(
                "tools/call",
                json!({ "name": "look", "arguments": { "mode": "shet", "t": 2 } }),
            )
            .await;
        assert_eq!(bad_mode["result"]["isError"], true);
        let refusal: Value =
            serde_json::from_str(bad_mode["result"]["content"][0]["text"].as_str().unwrap())
                .unwrap();
        assert_eq!(refusal["error"], "bad_input");
        assert_eq!(refusal["next"], r#"look {"mode":"sheet","t":2}"#);
        assert!(backend.calls().is_empty());

        // `look` has keepUnknownKeys -> `option` and `round` pass through; image content returned.
        let (_, look_res) = client
            .request(
                "tools/call",
                json!({
                    "name": "look",
                    "arguments": { "mode": "try", "option": "A", "round": "T1", "t": 1.5 }
                }),
            )
            .await;
        assert!(look_res["result"]["isError"].is_null());
        assert_eq!(
            look_res["result"]["content"],
            json!([
                { "type": "text", "text": "sheet s1 · 12 frames" },
                { "type": "image", "data": TINY_PNG_B64, "mimeType": "image/png" }
            ])
        );

        // `status` is strict -> unknown keys stripped.
        let _ = client
            .request(
                "tools/call",
                json!({ "name": "status", "arguments": { "project": "demo", "bogus": 123 } }),
            )
            .await;

        // `render` expands `~/Movies` and leaves `~other/renders` alone.
        let _ = client
            .request(
                "tools/call",
                json!({ "name": "render", "arguments": { "action": "start", "out": "~/Movies", "width": 640 } }),
            )
            .await;
        let _ = client
            .request(
                "tools/call",
                json!({ "name": "render", "arguments": { "action": "start", "out": "~other/renders" } }),
            )
            .await;

        // Error from backend propagates as `isError: true`.
        let (_, err_res) = client
            .request("tools/call", json!({ "name": "check", "arguments": {} }))
            .await;
        assert_eq!(err_res["result"]["isError"], true);

        let calls = backend.calls();
        assert_eq!(calls.len(), 5);
        assert_eq!(calls[0].verb, ToolVerb::Look);
        assert_eq!(calls[0].input["option"], "A");
        assert_eq!(calls[0].input["round"], "T1");
        assert_eq!(calls[0].caller.channel, "mcp");
        assert_eq!(calls[0].caller.client.as_deref(), Some("codex"));
        assert_eq!(calls[0].caller.session_id.as_deref(), Some("agent-4242"));

        assert_eq!(calls[1].verb, ToolVerb::Status);
        assert!(calls[1].input.get("bogus").is_none());
        assert_eq!(calls[1].input["project"], "demo");

        assert_eq!(calls[2].verb, ToolVerb::Render);
        assert_eq!(calls[2].input["out"], "/fake-home/someone/Movies");
        assert_eq!(calls[2].input["width"], 640); // kept via keepUnknownKeys

        assert_eq!(calls[3].verb, ToolVerb::Render);
        assert_eq!(calls[3].input["out"], "~other/renders");

        client.shutdown(handle).await;
    }

    #[tokio::test]
    async fn x_kino_tools_hot_reload_emits_list_changed_and_allows_new_modes() {
        let backend = Arc::new(FakeBackend::new());
        let mut updated_tools = default_agent_tools();
        // Add a brand new look mode `"newmode"` to simulate a newer kino server.
        let look_json = updated_tools[3].to_json_string();
        let mut look_val: Value = serde_json::from_str(&look_json).unwrap();
        look_val["inputSchema"]["properties"]["mode"]["enum"]
            .as_array_mut()
            .unwrap()
            .push(json!("newmode"));
        updated_tools[3] = compact_tool(&JsonNode::from_value(&look_val));
        let snapshot = ToolListSnapshot::from_tools(updated_tools);

        backend.set_remote_tools(Some(snapshot.hash.clone()), Some(Ok(snapshot.clone())));

        let (mut client, handle) = TestClient::spawn(backend.clone(), default_options());
        let _ = client
            .request("initialize", json!({ "capabilities": {} }))
            .await;

        // First call sends the new mode that the old schema did not know.
        let id = client.next_id;
        client.next_id += 1;
        client
            .send_raw(
                &json!({
                    "jsonrpc": "2.0",
                    "id": id,
                    "method": "tools/call",
                    "params": { "name": "look", "arguments": { "mode": "newmode" } }
                })
                .to_string(),
            )
            .await;

        let notif = client.read_json().await;
        assert_eq!(notif["method"], "notifications/tools/list_changed");

        let call_resp = client.read_json().await;
        assert_eq!(call_resp["id"], id);
        assert!(call_resp["result"]["isError"].is_null());
        assert_eq!(backend.calls().len(), 1);
        assert_eq!(backend.calls()[0].input["mode"], "newmode");

        // Subsequent `tools/list` serves the updated catalog.
        let (_, list) = client.request("tools/list", json!({})).await;
        let look_modes = list["result"]["tools"][3]["inputSchema"]["properties"]["mode"]["enum"]
            .as_array()
            .unwrap();
        assert!(look_modes.contains(&json!("newmode")));

        client.shutdown(handle).await;
    }

    #[tokio::test]
    async fn claude_channel_delivers_dashboard_notes_comments_and_stops_via_real_agent_service() {
        let tmp = TempDir::new("kino-mcp-service");
        let meter_path = tmp.path().join("meter.jsonl");
        let service = Arc::new(
            AgentService::open(ServiceConfig::new(tmp.path())).expect("open AgentService"),
        );

        let server = McpServer::new(service.clone(), McpServerConfig::default())
            .with_channels(true)
            .with_meter(MeterRecorder::with_path(&meter_path));

        let (client_to_server, server_from_client) = tokio::io::duplex(64 * 1024);
        let (server_to_client, client_from_server) = tokio::io::duplex(64 * 1024);
        let server_clone = server.clone();
        let handle = tokio::spawn(async move {
            server_clone
                .serve(server_from_client, server_to_client)
                .await
        });

        let mut client = TestClient {
            writer: client_to_server,
            reader: BufReader::new(client_from_server).lines(),
            next_id: 1,
        };

        // Initialize advertises `claude/channel` experimental capability.
        let (_, init) = client
            .request(
                "initialize",
                json!({ "clientInfo": { "name": "claude-code" }, "capabilities": {} }),
            )
            .await;
        assert_eq!(
            init["result"]["capabilities"]["experimental"]["claude/channel"],
            json!({})
        );
        assert!(
            init["result"]["instructions"]
                .as_str()
                .unwrap()
                .contains("<channel source=\"kino\"")
        );

        // Emit dashboard note, duplicate note, comment, and stop events through real AgentService!
        service.emit_event(json!({
            "type": "note",
            "projectId": "demo",
            "note": {
                "id": "N1",
                "status": "new",
                "text": "Make the headline bolder",
                "urgent": true,
                "time": 1.5,
                "layerId": "L1"
            }
        }));
        // Duplicate of N1 must be ignored.
        service.emit_event(json!({
            "type": "note",
            "projectId": "demo",
            "note": {
                "id": "N1",
                "status": "new",
                "text": "Make the headline bolder"
            }
        }));
        // Share-link comment.
        service.emit_event(json!({
            "type": "comment",
            "projectId": "demo",
            "comment": { "id": "CM1", "text": "Great opening beat" }
        }));
        // Dashboard stop event.
        service.emit_event(json!({
            "type": "stop",
            "projectId": "demo",
            "id": "S1",
            "text": "Paused by reviewer"
        }));

        let n1 = client.read_json().await;
        assert_eq!(n1["method"], "notifications/claude/channel");
        assert_eq!(
            n1["params"]["content"],
            "Make the headline bolder (urgent, at 1.5s, layer L1)"
        );
        assert_eq!(n1["params"]["meta"]["project"], "demo");
        assert_eq!(n1["params"]["meta"]["note_id"], "N1");

        let n2 = client.read_json().await;
        assert_eq!(n2["method"], "notifications/claude/channel");
        assert_eq!(n2["params"]["content"], "Great opening beat");
        assert_eq!(n2["params"]["meta"]["comment_id"], "CM1");

        let n3 = client.read_json().await;
        assert_eq!(n3["method"], "notifications/claude/channel");
        assert_eq!(n3["params"]["content"], "Paused by reviewer");
        assert_eq!(n3["params"]["meta"]["event"], "stop");
        assert_eq!(n3["params"]["meta"]["stop_id"], "S1");

        // Call a tool through real AgentService and verify KINO_METER_FILE telemetry JSONL.
        let (_, call_resp) = client
            .request(
                "tools/call",
                json!({ "name": "status", "arguments": { "project": "demo" } }),
            )
            .await;
        assert!(call_resp["result"]["content"][0]["text"].is_string());

        // Also test JSON-RPC parse error and unknown method error.
        client.send_raw("{not-json").await;
        let parse_err = client.read_json().await;
        assert_eq!(parse_err["error"]["code"], -32700);

        let (_, unknown_method) = client.request("nonexistent/method", json!({})).await;
        assert_eq!(unknown_method["error"]["code"], -32601);

        client.shutdown(handle).await;

        // Verify KINO_METER_FILE JSONL record written.
        let raw_meter = std::fs::read_to_string(&meter_path).expect("read meter file");
        let lines: Vec<&str> = raw_meter.lines().collect();
        assert_eq!(lines.len(), 1);
        let rec: MeterRecord = serde_json::from_str(lines[0]).expect("parse MeterRecord");
        assert_eq!(rec.tool, "status");
        assert!(rec.tokens > 0);
        assert!(rec.input_tokens > 0);
        assert!(rec.output_tokens > 0);
    }

    #[tokio::test]
    async fn claude_channel_acknowledges_notes_via_backend_and_skips_already_sent() {
        let backend = Arc::new(FakeBackend::new());
        let mut opts = default_options();
        opts.channels = true;
        let (mut client, handle) = TestClient::spawn(backend.clone(), opts);

        // Complete a round-trip so the server task has subscribed to the event broadcast channel.
        let _ = client.request("ping", json!({})).await;

        // Note already carrying channelAt is skipped.
        let _ = backend.events.send(json!({
            "type": "note",
            "projectId": "p1",
            "note": { "id": "N0", "status": "new", "text": "Already sent", "channelAt": "2026-01-01T00:00:00Z" }
        }));
        let _ = backend.events.send(json!({
            "type": "note",
            "projectId": "p1",
            "note": { "id": "N2", "status": "new", "text": "Adjust contrast" }
        }));

        let notif = client.read_json().await;
        assert_eq!(notif["params"]["meta"]["note_id"], "N2");
        assert_eq!(
            backend.channel_acks(),
            vec![("p1".to_string(), "N2".to_string())]
        );

        client.shutdown(handle).await;
    }

    #[tokio::test]
    async fn x_kino_tools_reload_failure_appends_reconnect_line() {
        let backend = Arc::new(FakeBackend::new());
        backend.set_remote_tools(
            Some("0000000000000000".to_string()),
            Some(Err("offline".to_string())),
        );
        let (mut client, handle) = TestClient::spawn(backend, default_options());

        for _ in 0..2 {
            let (_, resp) = client
                .request("tools/call", json!({ "name": "status", "arguments": {} }))
                .await;
            let content = resp["result"]["content"].as_array().unwrap();
            assert_eq!(content.last().unwrap()["text"], RECONNECT_LINE);
        }

        client.shutdown(handle).await;
    }

    #[tokio::test]
    async fn project_exports_out_expands_tilde_and_all_actions_topics_pass_validation() {
        let backend = Arc::new(FakeBackend::new());
        let (mut client, handle) = TestClient::spawn(backend.clone(), default_options());

        let _ = client
            .request(
                "tools/call",
                json!({
                    "name": "project",
                    "arguments": {
                        "action": "manage",
                        "options": { "resource": "exports", "action": "start", "out": "~/Exports" }
                    }
                }),
            )
            .await;
        let _ = client
            .request(
                "tools/call",
                json!({
                    "name": "project",
                    "arguments": {
                        "action": "manage",
                        "options": { "resource": "folders", "action": "create", "name": "~/not a path" }
                    }
                }),
            )
            .await;

        for action in NOTES_ACTIONS {
            let (_, resp) = client
                .request(
                    "tools/call",
                    json!({ "name": "notes", "arguments": { "action": action } }),
                )
                .await;
            assert!(
                resp["result"]["isError"].is_null(),
                "notes action {action} failed"
            );
        }
        for topic in LIBRARY_TOPICS {
            let (_, resp) = client
                .request(
                    "tools/call",
                    json!({ "name": "library", "arguments": { "topic": topic } }),
                )
                .await;
            assert!(
                resp["result"]["isError"].is_null(),
                "library topic {topic} failed"
            );
        }

        let calls = backend.calls();
        assert_eq!(
            calls[0].input["options"]["out"],
            "/fake-home/someone/Exports"
        );
        assert_eq!(calls[1].input["options"]["name"], "~/not a path");
        assert_eq!(calls.len(), 2 + NOTES_ACTIONS.len() + LIBRARY_TOPICS.len());

        client.shutdown(handle).await;
    }

    #[test]
    fn preview_registry_bounds_entries_fifo_at_twenty() {
        let mut reg = PreviewRegistry::new();
        let mut ids = Vec::new();
        for i in 0..25 {
            let meta = reg.register_entry(
                PathBuf::from(format!("/tmp/clip-{i}.mp4")),
                format!("clip-{i}.mp4"),
                3.0,
                1024,
                false,
            );
            ids.push(meta.id);
        }
        assert_eq!(reg.len(), preview::PREVIEWS_KEPT);
        // Oldest 5 were evicted; their IDs are now refused.
        for evicted in &ids[..5] {
            assert!(reg.preview_video(evicted).is_err());
        }
    }

    #[test]
    fn session_resolution_walks_past_shells_and_launchers_and_identifies_clients() {
        assert_eq!(named_session(Some("Orion_2")), Some("Orion_2".to_string()));
        assert_eq!(named_session(Some("Orion 2")), Some("Orion-2".to_string()));
        assert_eq!(named_session(Some("  ")), None);
        let long = named_session(Some(
            "this-is-a-very-long-agent-session-name-exceeding-limit",
        ))
        .unwrap();
        assert_eq!(long.len(), 32);

        let ps_table = "\
  100   1 /Applications/Cursor.app/Contents/MacOS/Cursor
  200 100 /usr/local/bin/claude --mcp
  300 200 /bin/zsh -c npx kino mcp
  400 300 node /usr/local/lib/node_modules/npm/bin/npx-cli.js kino mcp
  500 400 /usr/bin/caffeinate -i perl -e system(@ARGV)
  600 500 perl -e exec @ARGV
";
        let procs = parse_process_table(ps_table);
        let chain = process_chain(&procs, 600);
        assert_eq!(chain.len(), 6);
        assert!(chain[0].passes); // perl -e
        assert!(chain[1].passes); // caffeinate
        assert!(chain[2].passes); // node npx-cli.js
        assert!(chain[3].passes); // zsh
        assert!(!chain[4].passes); // claude

        let resolved = resolve_session_from_table(None, ps_table, 600, "agent-fallback");
        assert_eq!(resolved.session_id, "agent-200");
        assert_eq!(resolved.client_name.as_deref(), Some("claude-code"));
        assert_eq!(resolved.parent_pid, Some(200));

        let named = resolve_session_from_table(Some("crew-alpha"), ps_table, 600, "agent-fallback");
        assert_eq!(named.session_id, "crew-alpha");
        assert_eq!(named.client_name.as_deref(), Some("claude-code"));

        // Live OS parent-PID resolution on this host always yields a non-empty session_id.
        let live = resolve_current_session();
        assert!(!live.session_id.is_empty());
    }

    #[test]
    fn meter_token_and_image_estimators_match_kino_contract() {
        assert_eq!(estimate_text_tokens(r#"{"a":1}"#), 4);
        assert_eq!(estimate_text_tokens("hello world"), 5);
        let raw_png =
            base64::Engine::decode(&base64::engine::general_purpose::STANDARD, TINY_PNG_B64)
                .unwrap();
        assert_eq!(png_size(&raw_png), Some((1, 1)));
        assert_eq!(claude_image_size(1920, 1080, true), (1920, 1080));
        assert_eq!(estimate_image_tokens(1, 1, true), 1);
    }

    /// The person answers a kino question where their agent runs: kino makes the call itself, the
    /// agent's call waits meanwhile without holding up others, and an answer in the kino app
    /// closes the question here.
    #[tokio::test]
    async fn a_question_is_answered_in_the_agents_app_or_closed_from_kinos() {
        let dir = TempDir::new("kino-mcp-question");
        let service = AgentService::open(ServiceConfig::new(dir.path())).expect("open");
        let service = Arc::new(service);
        let (mut client, handle) = TestClient::spawn(service.clone(), default_options());
        let capabilities = json!({ "capabilities": { "elicitation": {} } });
        client.request("initialize", capabilities).await;
        let store = service.store();
        let made = async || {
            let project = store
                .create_project(kino_schema::create_document(), None)
                .await;
            let id = project.expect("project").document.id;
            let args = json!({ "action": "archive", "id": id });
            (id, json!({ "name": "project", "arguments": args }))
        };
        let there = async |id: &str| {
            let project = store.get_project(id).await.expect("read");
            project.is_some_and(|p| p.trashed_at.is_none())
        };

        let (id, delete) = made().await;
        let (call, asked) = client.request("tools/call", delete).await;
        assert_eq!(asked["method"], "elicitation/create", "{asked}");
        assert!(there(&id).await);
        // Other messages go on while it waits.
        let (ping, pong) = client.request("ping", json!({})).await;
        assert_eq!(pong["id"], ping);
        let yes = json!({ "jsonrpc": "2.0", "id": asked["id"], "result": { "action": "accept", "content": {} } });
        client.send_raw(&yes.to_string()).await;
        let answer = client.read_json().await;
        assert_eq!(answer["id"], call);
        assert!(answer.to_string().contains("allowed it, here"), "{answer}");
        assert!(!there(&id).await, "{answer}");

        // Closed without an answer: nothing changes, and it still waits in the kino app.
        let (id, delete) = made().await;
        let (call, asked) = client.request("tools/call", delete).await;
        let no = json!({ "jsonrpc": "2.0", "id": asked["id"], "result": { "action": "cancel" } });
        client.send_raw(&no.to_string()).await;
        let answer = client.read_json().await;
        assert_eq!(answer["id"], call);
        assert!(answer.to_string().contains("awaiting_approval"), "{answer}");
        assert!(there(&id).await);

        // Answered in the kino app: the question goes, the call ends.
        let (id, delete) = made().await;
        let (call, asked) = client.request("tools/call", delete).await;
        let refuse = json!({ "project": id, "action": "reject", "id": "Q3" });
        let click = kino_agent::CallerContext::for_channel("desktop");
        let done = service.call(ToolVerb::Notes, refuse, click).await;
        assert!(done.expect("click").ok);
        let gone = client.read_json().await;
        assert_eq!(gone["method"], "notifications/cancelled");
        assert_eq!(gone["params"]["requestId"], asked["id"]);
        assert_eq!(client.read_json().await["id"], call);
        assert!(there(&id).await);
        client.shutdown(handle).await;
    }
}
