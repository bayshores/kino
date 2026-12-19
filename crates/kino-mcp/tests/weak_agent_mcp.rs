//! Real non-mocked `kino-mcp` weak-agent integration tests.
//!
//! Spawns `McpServer::serve` over `tokio::io::duplex` pipes with JSON-RPC 2.0 `initialize`
//! and `tools/call` against a real `AgentService` backed by an isolated temp directory.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kino_agent::{AgentService, ServiceConfig};
use kino_mcp::{McpServer, McpServerConfig};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader, DuplexStream};
use uuid::Uuid;

struct TempDataDir(PathBuf);

impl TempDataDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("kino-{prefix}-{}", Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for TempDataDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

struct McpTestClient {
    writer: tokio::io::WriteHalf<DuplexStream>,
    reader: BufReader<tokio::io::ReadHalf<DuplexStream>>,
    next_id: u64,
}

impl McpTestClient {
    fn new(client_stream: DuplexStream) -> Self {
        let (r, w) = tokio::io::split(client_stream);
        Self {
            writer: w,
            reader: BufReader::new(r),
            next_id: 1,
        }
    }

    async fn request(&mut self, method: &str, params: Value) -> Value {
        let id = self.next_id;
        self.next_id += 1;
        let line = serde_json::to_string(&json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params
        }))
        .expect("serialize request");
        self.writer.write_all(line.as_bytes()).await.expect("write");
        self.writer.write_all(b"\n").await.expect("write newline");
        self.writer.flush().await.expect("flush");

        loop {
            let mut resp_line = String::new();
            let n = self.reader.read_line(&mut resp_line).await.expect("read");
            assert!(n > 0, "MCP server closed stream before answering id={id}");
            let parsed: Value = serde_json::from_str(&resp_line).expect("valid JSON-RPC response");
            if parsed.get("id").and_then(Value::as_u64) == Some(id) {
                return parsed;
            }
        }
    }

    async fn initialize(&mut self) {
        let resp = self
            .request(
                "initialize",
                json!({
                    "protocolVersion": "2025-03-26",
                    "capabilities": {},
                    "clientInfo": { "name": "weak-agent-golden", "version": "0.1.0" }
                }),
            )
            .await;
        assert!(resp.get("result").is_some(), "initialize failed: {resp:#}");
    }

    async fn call_tool(&mut self, name: &str, arguments: Value) -> Value {
        let resp = self
            .request(
                "tools/call",
                json!({ "name": name, "arguments": arguments }),
            )
            .await;
        assert!(
            resp.get("error").is_none(),
            "JSON-RPC protocol error calling {name}({arguments}): {resp:#}"
        );
        resp["result"].clone()
    }
}

fn result_text(result: &Value) -> String {
    result["content"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|c| c["text"].as_str())
        .collect::<Vec<_>>()
        .join("\n")
}

/// Extract the exact `(tool, args)` from a `next: <tool> <json>` line in an MCP tool response.
fn parse_next_call(text: &str) -> Option<(String, Value)> {
    let line = text
        .lines()
        .find_map(|l| l.trim().strip_prefix("next:"))?
        .trim();
    if line.is_empty() {
        return None;
    }
    let (tool, rest) = line.split_once(char::is_whitespace).unwrap_or((line, "{}"));
    let args_str = rest.trim();
    let args: Value = if args_str.is_empty() {
        json!({})
    } else {
        serde_json::from_str(args_str)
            .unwrap_or_else(|e| panic!("invalid JSON in next: line `{line}`: {e}"))
    };
    Some((tool.to_string(), args))
}

/// Fill obvious `<placeholder>` string slots minimally so a blind walker can follow `next:`.
fn fill_placeholders(val: &mut Value) {
    match val {
        Value::String(s) => {
            if s.starts_with('<') && s.ends_with('>') {
                let lower = s.to_ascii_lowercase();
                *s = if lower.contains("name") || lower.contains("title") {
                    "Golden Demo".to_string()
                } else if lower.contains("ask") || lower.contains("prompt") {
                    "A crisp 5 second launch teaser".to_string()
                } else {
                    "launch teaser".to_string()
                };
            }
        }
        Value::Array(items) => {
            for item in items {
                fill_placeholders(item);
            }
        }
        Value::Object(map) => {
            for v in map.values_mut() {
                fill_placeholders(v);
            }
        }
        _ => {}
    }
}

const VALID_TOOLS: &[&str] = &[
    "status", "edit", "check", "look", "inspect", "render", "library", "history", "notes",
    "project",
];

#[tokio::test]
async fn blind_next_walker_from_empty_data_dir_has_valid_next_calls_and_no_loops() {
    let tmp = TempDataDir::new("mcp-walker");
    let svc =
        Arc::new(AgentService::open(ServiceConfig::new(tmp.path().to_path_buf())).expect("svc"));
    let server = McpServer::new(svc, McpServerConfig::default()).with_channels(false);

    let (client_stream, server_stream) = tokio::io::duplex(256 * 1024);
    let (sr, sw) = tokio::io::split(server_stream);
    let handle = tokio::spawn(async move { server.serve(sr, sw).await });

    let mut client = McpTestClient::new(client_stream);
    client.initialize().await;

    let mut seen_steps: HashSet<String> = HashSet::new();
    let mut current = ("status".to_string(), json!({}));
    let mut saw_project_create = false;
    let mut steps_taken = 0usize;

    for _ in 0..4 {
        let step_key = format!("{} {}", current.0, current.1);
        assert!(
            seen_steps.insert(step_key.clone()),
            "blind next: walker hit an infinite loop on `{step_key}`"
        );
        let res = client.call_tool(&current.0, current.1.clone()).await;
        let text = result_text(&res);
        assert_ne!(
            res["isError"], true,
            "blind follow-up {}({}) was refused: {text}",
            current.0, current.1
        );
        steps_taken += 1;

        if current.0 == "project"
            && matches!(current.1["action"].as_str(), Some("create") | Some("new"))
        {
            saw_project_create = true;
        }

        let Some((next_tool, mut next_args)) = parse_next_call(&text) else {
            break;
        };
        assert!(
            VALID_TOOLS.contains(&next_tool.as_str()),
            "next: returned unknown tool `{next_tool}` in `{text}`"
        );
        fill_placeholders(&mut next_args);
        if next_tool == "notes" && next_args["action"] == "brief" {
            break;
        }
        current = (next_tool, next_args);
    }

    assert!(
        steps_taken >= 2,
        "expected walker to advance at least 2 steps"
    );
    assert!(
        saw_project_create,
        "expected blind walker from empty data dir to follow next: into project create"
    );

    drop(client);
    let _ = handle.await;
}

#[tokio::test]
async fn mcp_boundary_coercion_executes_stringified_scalars_aliases_and_declared_keys() {
    let tmp = TempDataDir::new("mcp-coerce");
    let svc =
        Arc::new(AgentService::open(ServiceConfig::new(tmp.path().to_path_buf())).expect("svc"));
    let server = McpServer::new(svc, McpServerConfig::default()).with_channels(false);

    let (client_stream, server_stream) = tokio::io::duplex(256 * 1024);
    let (sr, sw) = tokio::io::split(server_stream);
    let handle = tokio::spawn(async move { server.serve(sr, sw).await });

    let mut client = McpTestClient::new(client_stream);
    client.initialize().await;

    // 1. project.action alias "new" -> "create"
    let created = client
        .call_tool(
            "project",
            json!({ "action": "new", "name": "Coercion Cut" }),
        )
        .await;
    let created_txt = result_text(&created);
    assert_ne!(
        created["isError"], true,
        "project new failed: {created_txt}"
    );
    assert!(
        created_txt.contains("Coercion Cut"),
        "unexpected create text: {created_txt}"
    );
    let pid = created["structuredContent"]["project"]
        .as_str()
        .or_else(|| {
            created_txt
                .split_whitespace()
                .find(|w| w.starts_with("proj-") || w.len() == 36)
        })
        .map(str::to_string);

    // 2. status with stringified bool fresh: "true"
    let mut status_args = json!({ "fresh": "true" });
    if let Some(ref p) = pid {
        status_args["project"] = json!(p);
    }
    let st = client.call_tool("status", status_args).await;
    let st_txt = result_text(&st);
    assert_ne!(
        st["isError"], true,
        "status fresh=\"true\" failed: {st_txt}"
    );
    assert!(
        parse_next_call(&st_txt).is_some(),
        "missing next: in {st_txt}"
    );

    // 3. edit with stringified bool dry_run: "true", then real add_layer
    let mut dry_args = json!({
        "dry_run": "true",
        "ops": [{
            "op": "add_layer",
            "layerType": "text",
            "properties": { "text": "Dry Run Text" }
        }]
    });
    if let Some(ref p) = pid {
        dry_args["project"] = json!(p);
    }
    let dry = client.call_tool("edit", dry_args).await;
    assert_ne!(
        dry["isError"],
        true,
        "edit dry_run=\"true\" failed: {}",
        result_text(&dry)
    );

    let mut edit_args = json!({
        "ops": [{
            "op": "add_layer",
            "layerType": "text",
            "properties": { "text": "Live Text" }
        }]
    });
    if let Some(ref p) = pid {
        edit_args["project"] = json!(p);
    }
    let edited = client.call_tool("edit", edit_args).await;
    let edit_txt = result_text(&edited);
    assert_ne!(edited["isError"], true, "edit add_layer failed: {edit_txt}");
    assert!(
        parse_next_call(&edit_txt).is_some(),
        "missing next: in {edit_txt}"
    );

    // 4. inspect with scalar-to-array targets: "L1" and stringified number at: "0.5"
    let mut insp_args = json!({ "targets": "L1", "at": "0.5" });
    if let Some(ref p) = pid {
        insp_args["project"] = json!(p);
    }
    let insp = client.call_tool("inspect", insp_args).await;
    let insp_txt = result_text(&insp);
    assert_ne!(insp["isError"], true, "inspect coerced failed: {insp_txt}");
    assert!(
        parse_next_call(&insp_txt).is_some(),
        "missing next: in {insp_txt}"
    );

    // 5. check with declared keys listen/scope/limit coerced from strings
    let mut check_args =
        json!({ "listen": "false", "scope": "scene", "limit": "5", "pixels": "false" });
    if let Some(ref p) = pid {
        check_args["project"] = json!(p);
    }
    let chk = client.call_tool("check", check_args).await;
    let chk_txt = result_text(&chk);
    assert_ne!(chk["isError"], true, "check coerced failed: {chk_txt}");
    assert!(
        parse_next_call(&chk_txt).is_some(),
        "missing next: in {chk_txt}"
    );

    // 6. library.topic alias "recipes" -> "blocks"
    let lib = client
        .call_tool("library", json!({ "topic": "recipes" }))
        .await;
    let lib_txt = result_text(&lib);
    assert_ne!(lib["isError"], true, "library recipes failed: {lib_txt}");
    assert!(
        lib_txt.contains("Blocks:") && lib_txt.contains("recipe(s)"),
        "expected blocks/recipes summary, got: {lib_txt}"
    );

    // 7. render.format alias "png-sequence" -> "png-zip" (accepted by schema validation/coercion)
    let schema = kino_mcp::default_agent_tools()
        .into_iter()
        .find(|t| t.get("name").and_then(|n| n.as_str()) == Some("render"))
        .and_then(|t| t.get("inputSchema").cloned())
        .expect("render schema");
    let coerced = kino_mcp::validate_tool_input(
        "render",
        &schema,
        &json!({ "format": "png-sequence", "quality": "draft" }),
    )
    .expect("render png-sequence alias must coerce cleanly");
    assert_eq!(coerced["format"], json!("png-zip"));

    drop(client);
    let _ = handle.await;
}
