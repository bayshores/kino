//! Custom JSON-RPC 2.0 newline-delimited stdio MCP server implementation.
//!
//! Handles `initialize`, `notifications/initialized`, `ping`, `tools/list`, `tools/call`,
//! `resources/list`, `resources/read` (`ui://kino/preview`), `notifications/tools/list_changed`
//! on `x-kino-tools` hot reload, and `notifications/claude/channel` push notifications for
//! dashboard notes, comments, stops, and holds.

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;
use std::time::Instant;

use kino_agent::{AgentError, AgentService, CallerContext, ToolResponse, ToolVerb};
use serde::Serialize;
use serde_json::value::RawValue;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::broadcast;

use crate::McpError;
use crate::preview::{
    PREVIEW_META_KEY, PREVIEW_MIME, PREVIEW_TOOL, PREVIEW_URI, PreviewRegistry, client_shows_apps,
    preview_page,
};
use crate::session::{MeterRecorder, ResolvedSession};
use crate::tools::{
    AGENT_INSTRUCTIONS, CHANNEL_INSTRUCTIONS, JsonNode, RECONNECT_LINE, RELOADED_LINE,
    ToolListSnapshot, append_result_line, default_agent_tools, parse_verb, render_preview_tool,
    schema_refusal, tool_result_error, tool_result_from_response, tools_hash, validate_tool_input,
    with_home_folders,
};

/// Default MCP protocol version advertised when the client omits one.
pub const DEFAULT_PROTOCOL_VERSION: &str = "2025-03-26";

/// Server name reported in `initialize`.
pub const SERVER_NAME: &str = "kino";

/// Server version reported in `initialize`.
pub const SERVER_VERSION: &str = "0.2.0";

/// How often an open question is looked up in the kino app; nothing runs while none is open.
const LOOK_ELSEWHERE: std::time::Duration = std::time::Duration::from_secs(1);

const MAX_SENT_CHANNEL_KEYS: usize = 2_000;

/// Backend abstraction connecting the MCP protocol loop to [`AgentService`] or a test double.
pub trait ToolBackend: Send + Sync {
    fn call(
        &self,
        verb: ToolVerb,
        input: Value,
        caller: CallerContext,
    ) -> Pin<Box<dyn Future<Output = Result<ToolResponse, AgentError>> + Send + '_>>;

    fn subscribe_events(&self) -> broadcast::Receiver<Value>;

    /// Latest `x-kino-tools` hash reported by the backing kino server, if any.
    fn remote_tools_hash(&self) -> Option<String> {
        None
    }

    /// Fetch the full updated tool catalog when `x-kino-tools` changes.
    fn fetch_remote_tools(
        &self,
    ) -> Pin<Box<dyn Future<Output = Result<ToolListSnapshot, McpError>> + Send + '_>> {
        Box::pin(async {
            Err(McpError::Protocol(
                "remote tool catalog is unavailable".to_string(),
            ))
        })
    }

    /// How a question that waits (`question.waits`) was answered elsewhere, in words; `None` while
    /// it still waits. Read from the saved state, so asking costs a file stamp.
    fn answered(&self, _waits: &Value) -> Option<String> {
        None
    }

    /// Acknowledge that a dashboard note was pushed over `notifications/claude/channel`.
    fn mark_channel_sent(
        &self,
        _project_id: &str,
        _note_id: &str,
    ) -> Pin<Box<dyn Future<Output = ()> + Send + '_>> {
        Box::pin(async {})
    }
}

impl ToolBackend for AgentService {
    fn call(
        &self,
        verb: ToolVerb,
        input: Value,
        caller: CallerContext,
    ) -> Pin<Box<dyn Future<Output = Result<ToolResponse, AgentError>> + Send + '_>> {
        Box::pin(async move { AgentService::call(self, verb, input, caller).await })
    }

    fn subscribe_events(&self) -> broadcast::Receiver<Value> {
        AgentService::subscribe_events(self)
    }

    fn answered(&self, waits: &Value) -> Option<String> {
        if waits["hold"] == true {
            let held = self.dashboard_state().hold().on;
            return (!held).then(|| "kino goes on.".to_string());
        }
        let asked = self
            .dashboard_state()
            .get_approval(waits["approval"].as_str()?)?;
        let ran = asked.result.as_ref().map(|ran| ran.text.as_str());
        match asked.status.as_str() {
            "pending" => None,
            // Allowed, and its call is still running.
            "allowed" if ran.is_none() && !asked.resend => None,
            status => Some(format!(
                "{} {status}. {}",
                asked.id,
                ran.unwrap_or(&asked.summary)
            )),
        }
    }
}

/// A question shown in the agent's app (`elicitation/create`) while the tool call that raised it
/// waits for its answer.
struct OpenQuestion {
    call_id: Value,
    tool: String,
    args: Value,
    started: Instant,
    /// The answer the call gets when nobody answers here.
    unanswered: Value,
    question: Value,
}

/// Whether the client can show a question with buttons: it declares `elicitation`, and not only
/// for opening links.
fn client_asks(capabilities: Option<&Value>) -> bool {
    capabilities
        .and_then(|c| c["elicitation"].as_object())
        .is_some_and(|kinds| kinds.is_empty() || kinds.contains_key("form"))
}

/// Runtime options for one MCP server session.
#[derive(Debug, Clone)]
pub struct ProtocolOptions {
    pub channels: bool,
    pub client_name_override: Option<String>,
    pub session: ResolvedSession,
    pub meter: MeterRecorder,
    pub home_override: Option<String>,
}

#[derive(Serialize)]
struct JsonRpcResponse<'a> {
    jsonrpc: &'static str,
    id: Value,
    result: &'a RawValue,
}

#[derive(Serialize)]
struct JsonRpcErrorResponse {
    jsonrpc: &'static str,
    id: Value,
    error: JsonRpcErrorBody,
}

#[derive(Serialize)]
struct JsonRpcErrorBody {
    code: i32,
    message: String,
}

#[derive(Serialize)]
struct JsonRpcNotification {
    jsonrpc: &'static str,
    method: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    params: Option<Value>,
}

fn serialize_ok_value(id: Value, result: &Value) -> String {
    let raw = serde_json::to_string(result).unwrap_or_else(|_| "{}".to_string());
    let raw_box = RawValue::from_string(raw).expect("valid serialized json");
    serde_json::to_string(&JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result: &raw_box,
    })
    .unwrap_or_else(|_| r#"{"jsonrpc":"2.0","id":null,"result":{}}"#.to_string())
}

fn serialize_ok_raw(id: Value, result: &RawValue) -> String {
    serde_json::to_string(&JsonRpcResponse {
        jsonrpc: "2.0",
        id,
        result,
    })
    .unwrap_or_else(|_| r#"{"jsonrpc":"2.0","id":null,"result":{}}"#.to_string())
}

fn serialize_error(id: Value, code: i32, message: impl Into<String>) -> String {
    serde_json::to_string(&JsonRpcErrorResponse {
        jsonrpc: "2.0",
        id,
        error: JsonRpcErrorBody {
            code,
            message: message.into(),
        },
    })
    .unwrap_or_else(|_| {
        r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32603,"message":"internal error"}}"#
            .to_string()
    })
}

fn serialize_notification(method: &'static str, params: Option<Value>) -> String {
    serde_json::to_string(&JsonRpcNotification {
        jsonrpc: "2.0",
        method,
        params,
    })
    .unwrap_or_else(|_| format!(r#"{{"jsonrpc":"2.0","method":"{method}"}}"#))
}

struct ProtocolState {
    backend: Arc<dyn ToolBackend>,
    options: ProtocolOptions,
    own_tools: Vec<JsonNode>,
    own_hash: String,
    live_tools: Option<ToolListSnapshot>,
    outdated: bool,
    client_name: Option<String>,
    client_shows_apps: bool,
    preview_tool_registered: bool,
    previews: PreviewRegistry,
    sent_channel_keys: HashSet<String>,
    client_asks: bool,
    /// Questions open in the agent's app, by the id kino gave each.
    questions: BTreeMap<String, OpenQuestion>,
    next_question: u64,
}

impl ProtocolState {
    fn new(backend: Arc<dyn ToolBackend>, options: ProtocolOptions) -> Self {
        let own_tools = default_agent_tools();
        let own_hash = tools_hash(&own_tools);
        let client_name = options
            .client_name_override
            .clone()
            .or_else(|| options.session.client_name.clone());
        Self {
            backend,
            options,
            own_tools,
            own_hash,
            live_tools: None,
            outdated: false,
            client_name,
            client_shows_apps: false,
            preview_tool_registered: false,
            previews: PreviewRegistry::new(),
            sent_channel_keys: HashSet::new(),
            client_asks: false,
            questions: BTreeMap::new(),
            next_question: 1,
        }
    }

    fn current_hash(&self) -> &str {
        self.live_tools
            .as_ref()
            .map(|s| s.hash.as_str())
            .unwrap_or(self.own_hash.as_str())
    }

    fn effective_tools(&self) -> Vec<JsonNode> {
        let mut tools = match &self.live_tools {
            Some(live) => live.tools.clone(),
            None => self.own_tools.clone(),
        };
        if self.preview_tool_registered {
            tools.push(render_preview_tool());
        }
        tools
    }

    async fn handle_line(&mut self, line: &str) -> Vec<String> {
        let msg: Value = match serde_json::from_str(line) {
            Ok(v) => v,
            Err(err) => {
                return vec![serialize_error(
                    Value::Null,
                    -32700,
                    format!("Parse error: {err}"),
                )];
            }
        };

        let Some(obj) = msg.as_object() else {
            return vec![serialize_error(
                Value::Null,
                -32600,
                "Invalid Request: expected JSON object",
            )];
        };

        let id = obj.get("id").cloned();
        if !obj.contains_key("method")
            && let Some(question) = id
                .as_ref()
                .and_then(Value::as_str)
                .and_then(|id| self.questions.remove(id))
        {
            let action = obj.get("result").and_then(|r| r["action"].as_str());
            return vec![self.finish_question(question, action).await];
        }
        let Some(method) = obj.get("method").and_then(Value::as_str) else {
            return match id {
                Some(req_id) => vec![serialize_error(
                    req_id,
                    -32600,
                    "Invalid Request: missing method",
                )],
                None => Vec::new(),
            };
        };
        let params = obj.get("params").cloned().unwrap_or(Value::Null);

        match method {
            "initialize" => {
                let Some(req_id) = id else {
                    return Vec::new();
                };
                vec![self.handle_initialize(req_id, &params)]
            }
            "notifications/initialized" => self.handle_initialized(),
            // The agent gave up the call: its question goes too, and still waits in the kino app.
            "notifications/cancelled" => {
                let gone = |open: &OpenQuestion| open.call_id == params["requestId"];
                let ids: Vec<String> = (self.questions.iter())
                    .filter(|(_, open)| gone(open))
                    .map(|(id, _)| id.clone())
                    .collect();
                ids.iter().map(|id| self.close_question(id).1).collect()
            }
            "ping" => {
                let Some(req_id) = id else {
                    return Vec::new();
                };
                vec![serialize_ok_value(req_id, &json!({}))]
            }
            "tools/list" => {
                let Some(req_id) = id else {
                    return Vec::new();
                };
                vec![self.handle_tools_list(req_id)]
            }
            "tools/call" => {
                let Some(req_id) = id else {
                    return Vec::new();
                };
                self.handle_tools_call(req_id, &params).await
            }
            "resources/list" => {
                let Some(req_id) = id else {
                    return Vec::new();
                };
                vec![self.handle_resources_list(req_id)]
            }
            "resources/read" => {
                let Some(req_id) = id else {
                    return Vec::new();
                };
                vec![self.handle_resources_read(req_id, &params)]
            }
            _ => match id {
                Some(req_id) => vec![serialize_error(
                    req_id,
                    -32601,
                    format!("Method not found: {method}"),
                )],
                None => Vec::new(),
            },
        }
    }

    fn handle_initialize(&mut self, id: Value, params: &Value) -> String {
        if let Some(name) = params
            .get("clientInfo")
            .and_then(|c| c.get("name"))
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            self.client_name = Some(name.to_string());
        }
        self.client_shows_apps = client_shows_apps(params.get("capabilities"));
        self.client_asks = client_asks(params.get("capabilities"));

        let protocol_version = params
            .get("protocolVersion")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or(DEFAULT_PROTOCOL_VERSION);

        let mut capabilities = Map::new();
        capabilities.insert("tools".to_string(), json!({ "listChanged": true }));
        capabilities.insert("resources".to_string(), json!({ "listChanged": false }));
        if self.options.channels {
            capabilities.insert("experimental".to_string(), json!({ "claude/channel": {} }));
        }

        let instructions = if self.options.channels {
            format!("{AGENT_INSTRUCTIONS}\n\n{CHANNEL_INSTRUCTIONS}")
        } else {
            AGENT_INSTRUCTIONS.to_string()
        };

        let result = json!({
            "protocolVersion": protocol_version,
            "capabilities": Value::Object(capabilities),
            "serverInfo": {
                "name": SERVER_NAME,
                "version": SERVER_VERSION,
            },
            "instructions": instructions,
        });
        serialize_ok_value(id, &result)
    }

    fn handle_initialized(&mut self) -> Vec<String> {
        if self.client_shows_apps && !self.preview_tool_registered {
            self.preview_tool_registered = true;
            return vec![serialize_notification(
                "notifications/tools/list_changed",
                None,
            )];
        }
        Vec::new()
    }

    fn handle_tools_list(&self, id: Value) -> String {
        let payload = JsonNode::obj(vec![("tools", JsonNode::Array(self.effective_tools()))]);
        match payload.to_raw_value() {
            Ok(raw) => serialize_ok_raw(id, &raw),
            Err(err) => serialize_error(id, -32603, format!("Failed to serialize tools: {err}")),
        }
    }

    fn handle_resources_list(&self, id: Value) -> String {
        let result = json!({
            "resources": [
                {
                    "uri": PREVIEW_URI,
                    "name": "kino preview",
                    "description": "Plays a render in the chat",
                    "mimeType": PREVIEW_MIME,
                }
            ]
        });
        serialize_ok_value(id, &result)
    }

    fn handle_resources_read(&self, id: Value, params: &Value) -> String {
        let Some(uri) = params.get("uri").and_then(Value::as_str) else {
            return serialize_error(id, -32602, "Invalid params: missing uri");
        };
        if uri != PREVIEW_URI {
            return serialize_error(id, -32002, format!("Resource not found: {uri}"));
        }
        let result = json!({
            "contents": [
                {
                    "uri": PREVIEW_URI,
                    "mimeType": PREVIEW_MIME,
                    "text": preview_page(),
                }
            ]
        });
        serialize_ok_value(id, &result)
    }

    async fn handle_tools_call(&mut self, id: Value, params: &Value) -> Vec<String> {
        let Some(name) = params.get("name").and_then(Value::as_str) else {
            return vec![serialize_error(
                id,
                -32602,
                "Invalid params: missing tool name",
            )];
        };
        let raw_args = params
            .get("arguments")
            .cloned()
            .unwrap_or_else(|| json!({}));

        let started = Instant::now();
        let mut notifications = Vec::new();

        // App-only `render_preview` helper tool.
        if name == PREVIEW_TOOL {
            let result = if !self.preview_tool_registered {
                tool_result_error(format!("Tool {PREVIEW_TOOL} not found"))
            } else {
                self.call_render_preview(&raw_args)
            };
            let ms = started.elapsed().as_millis() as u64;
            self.options.meter.record(name, ms, &raw_args, &result);
            return vec![serialize_ok_value(id, &result)];
        }

        let Some(verb) = parse_verb(name) else {
            let result = tool_result_error(format!("Tool {name} not found"));
            let ms = started.elapsed().as_millis() as u64;
            self.options.meter.record(name, ms, &raw_args, &result);
            return vec![serialize_ok_value(id, &result)];
        };

        // Validate against local schema unless live reloaded tools are active.
        let validated_input = if self.live_tools.is_some() {
            match raw_args {
                Value::Null => json!({}),
                Value::Object(_) => raw_args.clone(),
                _ => {
                    let result = tool_result_error("Expected object arguments");
                    let ms = started.elapsed().as_millis() as u64;
                    self.options.meter.record(name, ms, &raw_args, &result);
                    return vec![serialize_ok_value(id, &result)];
                }
            }
        } else {
            let schema = self
                .own_tools
                .iter()
                .find(|t| t.get("name").and_then(JsonNode::as_str) == Some(name))
                .and_then(|t| t.get("inputSchema"));

            match schema {
                Some(schema_node) => match validate_tool_input(name, schema_node, &raw_args) {
                    Ok(cleaned) => cleaned,
                    Err(err) => {
                        // Before refusing, check if kino updated its tool list.
                        if let Some(reloaded) = self.try_reload_on_refusal(&mut notifications).await
                        {
                            if reloaded {
                                match raw_args {
                                    Value::Null => json!({}),
                                    Value::Object(_) => raw_args.clone(),
                                    _ => json!({}),
                                }
                            } else {
                                let result = append_result_line(
                                    schema_refusal(name, &raw_args, &err),
                                    RECONNECT_LINE,
                                );
                                let ms = started.elapsed().as_millis() as u64;
                                self.options.meter.record(name, ms, &raw_args, &result);
                                notifications.push(serialize_ok_value(id, &result));
                                return notifications;
                            }
                        } else {
                            let mut result = schema_refusal(name, &raw_args, &err);
                            if self.outdated {
                                result = append_result_line(result, RECONNECT_LINE);
                            }
                            let ms = started.elapsed().as_millis() as u64;
                            self.options.meter.record(name, ms, &raw_args, &result);
                            notifications.push(serialize_ok_value(id, &result));
                            return notifications;
                        }
                    }
                },
                None => raw_args.clone(),
            }
        };

        let prepared_input =
            with_home_folders(name, validated_input, self.options.home_override.as_deref());
        let caller = self.build_caller_context(&prepared_input);

        let mut question = Value::Null;
        let mut result = match self.backend.call(verb, prepared_input, caller).await {
            Ok(response) => {
                question = response.data["question"].clone();
                let mut mcp_result = tool_result_from_response(&response);
                if verb == ToolVerb::Render
                    && response.ok
                    && self.client_shows_apps
                    && let Some(meta) = self.previews.register_from_render_data(&response.data)
                    && let Some(obj) = mcp_result.as_object_mut()
                {
                    let meta_entry = obj.entry("_meta".to_string()).or_insert_with(|| json!({}));
                    if let Some(meta_obj) = meta_entry.as_object_mut() {
                        meta_obj.insert(
                            PREVIEW_META_KEY.to_string(),
                            serde_json::to_value(meta).unwrap_or(Value::Null),
                        );
                    }
                }
                mcp_result
            }
            Err(err) => {
                let err_resp = err.into_response();
                tool_result_from_response(&err_resp)
            }
        };

        // Check `x-kino-tools` hash after the call for hot reload.
        if let Some(remote_hash) = self.backend.remote_tools_hash()
            && !remote_hash.is_empty()
            && remote_hash != self.current_hash()
        {
            match self.reload_remote_tools(&mut notifications).await {
                true => result = append_result_line(result, RELOADED_LINE),
                false => result = append_result_line(result, RECONNECT_LINE),
            }
        } else if self.outdated {
            result = append_result_line(result, RECONNECT_LINE);
        }

        // The person can answer where the agent runs: the call waits for them there.
        if self.client_asks && question.is_object() {
            let ask_id = format!("kino-ask-{}", self.next_question);
            self.next_question += 1;
            notifications.push(
                json!({
                    "jsonrpc": "2.0", "id": ask_id, "method": "elicitation/create",
                    "params": {
                        "message": question["words"],
                        "requestedSchema": { "type": "object", "properties": {} },
                    },
                })
                .to_string(),
            );
            self.questions.insert(
                ask_id,
                OpenQuestion {
                    call_id: id,
                    tool: name.to_string(),
                    args: raw_args,
                    started,
                    unanswered: result,
                    question,
                },
            );
            return notifications;
        }

        let ms = started.elapsed().as_millis() as u64;
        self.options.meter.record(name, ms, &raw_args, &result);

        notifications.push(serialize_ok_value(id, &result));
        notifications
    }

    /// The call's own answer once its question ended: what kino did after Accept or Decline, or
    /// the first answer (it waits in the kino app) when the question was closed or not shown.
    async fn finish_question(&mut self, open: OpenQuestion, action: Option<&str>) -> String {
        let (call, said) = match action {
            Some("accept") => (&open.question["allow"], "allowed"),
            Some("decline") => (&open.question["refuse"], "did not allow"),
            _ => (&Value::Null, ""),
        };
        let result = if call.is_object() {
            // The person's own click, carried by kino: the agent has no way to send this channel.
            let mut caller = self.build_caller_context(call);
            caller.channel = "asked".to_string();
            match self
                .backend
                .call(ToolVerb::Notes, call.clone(), caller)
                .await
            {
                Ok(done) => {
                    let mut done = tool_result_from_response(&done);
                    if let Some(text) = done["content"][0]["text"].as_str() {
                        let text = format!("The person {said} it, here in this app. {text}");
                        done["content"][0]["text"] = json!(text);
                    }
                    done
                }
                Err(err) => tool_result_from_response(&err.into_response()),
            }
        } else {
            open.unanswered.clone()
        };
        self.end_question(open, &result)
    }

    fn end_question(&self, open: OpenQuestion, result: &Value) -> String {
        let ms = open.started.elapsed().as_millis() as u64;
        self.options
            .meter
            .record(&open.tool, ms, &open.args, result);
        serialize_ok_value(open.call_id, result)
    }

    /// Takes a question off the agent's app.
    fn close_question(&mut self, id: &str) -> (Option<OpenQuestion>, String) {
        let gone = serialize_notification(
            "notifications/cancelled",
            Some(json!({ "requestId": id, "reason": "answered in the kino app" })),
        );
        (self.questions.remove(id), gone)
    }

    /// Questions the person answered in the kino app instead: closed here, and the call goes on.
    fn answered_elsewhere(&mut self) -> Vec<String> {
        let done: Vec<(String, String)> = (self.questions.iter())
            .filter_map(|(id, open)| {
                let words = self.backend.answered(&open.question["waits"])?;
                Some((id.clone(), words))
            })
            .collect();
        let mut lines = Vec::new();
        for (id, words) in done {
            let (open, gone) = self.close_question(&id);
            lines.push(gone);
            if let Some(open) = open {
                let text = format!("The person answered in the kino app: {words}");
                let result = json!({ "content": [{ "type": "text", "text": text }] });
                lines.push(self.end_question(open, &result));
            }
        }
        lines
    }

    fn call_render_preview(&mut self, args: &Value) -> Value {
        let Some(id) = args.get("id").and_then(Value::as_str) else {
            return tool_result_error(
                "Unknown preview id: ask for the preview of a render this kino finished.",
            );
        };
        if id.chars().count() > 32 {
            return tool_result_error(
                "Unknown preview id: ask for the preview of a render this kino finished.",
            );
        }
        match self.previews.preview_video(id) {
            Ok(data_uri) => json!({ "content": [{ "type": "text", "text": data_uri }] }),
            Err(msg) => tool_result_error(msg),
        }
    }

    async fn try_reload_on_refusal(&mut self, notifications: &mut Vec<String>) -> Option<bool> {
        let remote_hash = match self.backend.remote_tools_hash() {
            Some(h) if !h.is_empty() => Some(h),
            _ => self
                .backend
                .fetch_remote_tools()
                .await
                .ok()
                .map(|snap| snap.hash),
        };
        let hash = remote_hash?;
        if hash == self.current_hash() {
            return None;
        }
        Some(self.reload_remote_tools(notifications).await)
    }

    async fn reload_remote_tools(&mut self, notifications: &mut Vec<String>) -> bool {
        match self.backend.fetch_remote_tools().await {
            Ok(snapshot) if !snapshot.hash.is_empty() && !snapshot.tools.is_empty() => {
                self.live_tools = Some(snapshot);
                self.outdated = false;
                notifications.push(serialize_notification(
                    "notifications/tools/list_changed",
                    None,
                ));
                true
            }
            _ => {
                self.outdated = true;
                false
            }
        }
    }

    fn build_caller_context(&self, input: &Value) -> CallerContext {
        let mut caller = CallerContext::for_channel("mcp");
        caller.session_id = Some(self.options.session.session_id.clone());
        caller.client = self.client_name.clone();
        caller.project_id = input
            .get("project")
            .and_then(Value::as_str)
            .map(ToString::to_string);
        caller.cwd = std::env::current_dir()
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        caller.meter_file = self.options.meter.path().map(ToOwned::to_owned);
        caller
    }

    async fn format_channel_notification(&mut self, event: &Value) -> Option<String> {
        let event_type = event.get("type").and_then(Value::as_str)?;
        let project_id = event
            .get("projectId")
            .or_else(|| event.get("project"))
            .and_then(Value::as_str)
            .unwrap_or("");

        match event_type {
            "comment" => {
                let comment = event.get("comment")?;
                let comment_id = comment.get("id").and_then(Value::as_str)?;
                let text = comment.get("text").and_then(Value::as_str)?;
                let key = format!("comment:{project_id}/{comment_id}");
                if !self.record_channel_key(key) {
                    return None;
                }
                Some(serialize_notification(
                    "notifications/claude/channel",
                    Some(json!({
                        "content": text,
                        "meta": {
                            "project": project_id,
                            "comment_id": comment_id,
                        }
                    })),
                ))
            }
            "note" => {
                let note = event.get("note")?;
                let status = note.get("status").and_then(Value::as_str).unwrap_or("new");
                if status != "new" {
                    return None;
                }
                if note.get("channelAt").is_some_and(|v| !v.is_null()) {
                    return None;
                }
                let note_id = note.get("id").and_then(Value::as_str)?;
                let text = note.get("text").and_then(Value::as_str)?;
                let key = format!("note:{project_id}/{note_id}");
                if !self.record_channel_key(key) {
                    return None;
                }

                let mut where_parts = Vec::new();
                if note.get("urgent").and_then(Value::as_bool) == Some(true) {
                    where_parts.push("urgent".to_string());
                }
                if let Some(t) = note.get("time").and_then(Value::as_f64) {
                    where_parts.push(format!("at {t}s"));
                }
                if let Some(layer_id) = note.get("layerId").and_then(Value::as_str)
                    && !layer_id.is_empty()
                {
                    where_parts.push(format!("layer {layer_id}"));
                }
                let content = if where_parts.is_empty() {
                    text.to_string()
                } else {
                    format!("{text} ({})", where_parts.join(", "))
                };

                self.backend.mark_channel_sent(project_id, note_id).await;

                Some(serialize_notification(
                    "notifications/claude/channel",
                    Some(json!({
                        "content": content,
                        "meta": {
                            "project": project_id,
                            "note_id": note_id,
                        }
                    })),
                ))
            }
            "stop" | "hold" | "checkpoint" => {
                let stop_id = event
                    .get("id")
                    .or_else(|| event.get("stopId"))
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if !stop_id.is_empty() {
                    let key = format!("{event_type}:{project_id}/{stop_id}");
                    if !self.record_channel_key(key) {
                        return None;
                    }
                }
                let text = event
                    .get("text")
                    .or_else(|| event.get("message"))
                    .or_else(|| event.get("reason"))
                    .and_then(Value::as_str)
                    .unwrap_or(event_type);
                let mut meta = Map::new();
                meta.insert("project".to_string(), json!(project_id));
                meta.insert("event".to_string(), json!(event_type));
                if !stop_id.is_empty() {
                    meta.insert("stop_id".to_string(), json!(stop_id));
                }
                Some(serialize_notification(
                    "notifications/claude/channel",
                    Some(json!({
                        "content": text,
                        "meta": Value::Object(meta),
                    })),
                ))
            }
            _ => None,
        }
    }

    fn record_channel_key(&mut self, key: String) -> bool {
        if self.sent_channel_keys.contains(&key) {
            return false;
        }
        if self.sent_channel_keys.len() >= MAX_SENT_CHANNEL_KEYS {
            self.sent_channel_keys.clear();
        }
        self.sent_channel_keys.insert(key);
        true
    }
}

async fn write_json_line<W: AsyncWrite + Unpin>(
    writer: &mut W,
    line: &str,
) -> Result<(), McpError> {
    writer.write_all(line.as_bytes()).await?;
    writer.write_all(b"\n").await?;
    writer.flush().await?;
    Ok(())
}

async fn recv_optional_event(
    rx: &mut Option<broadcast::Receiver<Value>>,
) -> Result<Value, broadcast::error::RecvError> {
    match rx {
        Some(receiver) => receiver.recv().await,
        None => std::future::pending().await,
    }
}

/// Serve the JSON-RPC 2.0 newline-delimited MCP protocol over arbitrary async reader/writer
/// streams (real stdio in production, `tokio::io::duplex` pipes in tests).
pub async fn serve_stream<R, W>(
    reader: R,
    mut writer: W,
    backend: Arc<dyn ToolBackend>,
    options: ProtocolOptions,
) -> Result<(), McpError>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let mut lines = BufReader::new(reader).lines();
    let mut event_rx = options.channels.then(|| backend.subscribe_events());
    let mut state = ProtocolState::new(backend, options);
    let mut elsewhere = tokio::time::interval(LOOK_ELSEWHERE);
    elsewhere.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);

    loop {
        tokio::select! {
            biased;
            line_res = lines.next_line() => {
                match line_res? {
                    Some(line) => {
                        let trimmed = line.trim();
                        if trimmed.is_empty() {
                            continue;
                        }
                        let outbound = state.handle_line(trimmed).await;
                        for msg in outbound {
                            write_json_line(&mut writer, &msg).await?;
                        }
                    }
                    None => break,
                }
            }
            _ = elsewhere.tick(), if !state.questions.is_empty() => {
                for msg in state.answered_elsewhere() {
                    write_json_line(&mut writer, &msg).await?;
                }
            }
            event_res = recv_optional_event(&mut event_rx), if event_rx.is_some() => {
                match event_res {
                    Ok(event) => {
                        if let Some(notif) = state.format_channel_notification(&event).await {
                            write_json_line(&mut writer, &notif).await?;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {
                        event_rx = None;
                    }
                }
            }
        }
    }

    Ok(())
}
