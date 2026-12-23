//! Black-box E2E parity tests exercising the compiled `kino` binary across MCP stdio pipes,
//! live HTTP/SSE/Share Viewer (`kino serve --port 0`), `--flag` refusal hints, and `kino setup --dry-run`.

use std::fs;
use std::io::{BufRead, BufReader, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use futures_util::StreamExt;
use serde_json::{Value, json};

static SEQ: AtomicU64 = AtomicU64::new(0);

struct TempDir(PathBuf);
impl TempDir {
    fn new(tag: &str) -> Self {
        let id = SEQ.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("kino-e2e-{tag}-{}-{id}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
    fn path(&self) -> &Path {
        &self.0
    }
}
impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn kino_bin() -> PathBuf {
    PathBuf::from(env!("CARGO_BIN_EXE_kino"))
}

fn send_rpc(
    stdin: &mut impl Write,
    reader: &mut BufReader<std::process::ChildStdout>,
    msg: Value,
) -> Value {
    writeln!(stdin, "{msg}").expect("write rpc");
    stdin.flush().expect("flush rpc");
    loop {
        let mut line = String::new();
        assert!(
            reader.read_line(&mut line).expect("read rpc") > 0,
            "unexpected MCP EOF"
        );
        let parsed: Value = serde_json::from_str(line.trim()).expect("valid json-rpc");
        if parsed.get("id").is_some() {
            return parsed;
        }
    }
}

#[test]
fn e2e_mcp_stdio_pipes_ten_tools_budget_and_verbs() {
    let data = TempDir::new("mcp-data");
    let home = TempDir::new("mcp-home");
    let mut child = Command::new(kino_bin())
        .args(["--data-dir", data.path().to_str().unwrap(), "mcp"])
        .env("HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn kino mcp");

    let mut stdin = child.stdin.take().unwrap();
    let mut reader = BufReader::new(child.stdout.take().unwrap());

    let init = send_rpc(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": { "protocolVersion": "2025-03-26", "clientInfo": { "name": "e2e", "version": "1.0" }, "capabilities": {} }
        }),
    );
    assert_eq!(init["result"]["serverInfo"]["name"], "kino");

    let list = send_rpc(
        &mut stdin,
        &mut reader,
        json!({
            "jsonrpc": "2.0", "id": 2, "method": "tools/list", "params": {}
        }),
    );
    let tools = list["result"]["tools"].as_array().expect("tools array");
    let names: Vec<&str> = tools.iter().filter_map(|t| t["name"].as_str()).collect();
    assert_eq!(
        names,
        vec![
            "status", "edit", "check", "look", "inspect", "render", "library", "history", "notes",
            "project"
        ]
    );
    let est_tokens = serde_json::to_string(&list["result"]["tools"])
        .unwrap()
        .len()
        .div_ceil(4);
    assert!(
        est_tokens <= kino_mcp::TOOL_LIST_TOKEN_BUDGET,
        "tokens {est_tokens} > budget"
    );

    let calls: Vec<(&str, Value)> = vec![
        (
            "project",
            json!({ "action": "create", "id": "demo", "name": "Demo", "width": 1280, "height": 720, "duration": 5 }),
        ),
        (
            "edit",
            json!({
                "project": "demo", "rev": 1, "request_id": "req-e2e-1",
                "ops": [{
                    "op": "add_layer", "layerType": "text", "name": "Headline",
                    "properties": { "text": "Hello kino", "fontSize": 64, "x": 120, "y": 140, "width": 600, "height": 100, "fill": "#ffffff" },
                    "animations": [{ "preset": "preset-fade", "start": 0.0, "duration": 0.5 }]
                }]
            }),
        ),
        ("status", json!({ "project": "demo" })),
        (
            "inspect",
            json!({ "project": "demo", "targets": ["L1"], "fields": ["x", "width"] }),
        ),
        ("check", json!({ "project": "demo", "pixels": false })),
        (
            "notes",
            json!({ "project": "demo", "action": "add", "text": "Tighten intro", "t": 0.5 }),
        ),
        (
            "notes",
            json!({ "project": "demo", "action": "set_plan", "steps": ["Draft scene", "Check timing"] }),
        ),
        ("library", json!({ "topic": "op", "name": "add_animation" })),
        ("history", json!({ "project": "demo", "action": "list" })),
    ];

    for (idx, (tool, args)) in calls.into_iter().enumerate() {
        let resp = send_rpc(
            &mut stdin,
            &mut reader,
            json!({
                "jsonrpc": "2.0", "id": 10 + idx, "method": "tools/call",
                "params": { "name": tool, "arguments": args }
            }),
        );
        assert!(resp.get("error").is_none(), "tool {tool} rpc error: {resp}");
        assert_ne!(
            resp["result"]["isError"],
            json!(true),
            "tool {tool} isError: {resp}"
        );
    }

    drop(stdin);
    assert!(child.wait().expect("wait kino mcp").success());
}

#[tokio::test]
async fn e2e_serve_endpoints_sse_and_share_viewer_html() {
    let data = TempDir::new("serve-data");
    let home = TempDir::new("serve-home");
    let mut child = Command::new(kino_bin())
        .args([
            "--data-dir",
            data.path().to_str().unwrap(),
            "serve",
            "--host",
            "127.0.0.1",
            "--port",
            "0",
        ])
        .env("HOME", home.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn kino serve");

    let mut reader = BufReader::new(child.stdout.take().unwrap());
    let mut line = String::new();
    reader.read_line(&mut line).expect("read listening line");
    let origin = line
        .trim()
        .strip_prefix("kino server listening on ")
        .expect("listening origin")
        .to_string();

    let client = reqwest::Client::builder()
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();

    let health: Value = client
        .get(format!("{origin}/api/health"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(health["ok"], true);

    let status_resp: Value = client
        .post(format!("{origin}/api/agent/status"))
        .json(&json!({}))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(status_resp["ok"], true);

    let sse = client
        .get(format!("{origin}/api/dashboard/stream"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(
        sse.headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("text/event-stream")
    );
    let mut stream = sse.bytes_stream();
    let chunk = tokio::time::timeout(Duration::from_secs(3), stream.next())
        .await
        .unwrap()
        .unwrap()
        .unwrap();
    let sse_text = String::from_utf8_lossy(&chunk);
    assert!(
        sse_text.contains("data:") || sse_text.contains("event:"),
        "unexpected sse: {sse_text}"
    );

    let created: Value = client
        .post(format!("{origin}/api/agent/project"))
        .json(&json!({ "action": "create", "id": "share-demo", "name": "Share Demo" }))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap()
        .json()
        .await
        .unwrap();
    assert_eq!(created["ok"], true);

    let share = kino_store::ShareStore::open(data.path())
        .unwrap()
        .create(
            "share-demo",
            kino_store::AccessRole::Comment,
            "E2E Reviewer",
        )
        .await
        .unwrap();
    let token = share.token;

    let viewer = client
        .get(format!("{origin}/s/{token}"))
        .send()
        .await
        .unwrap()
        .error_for_status()
        .unwrap();
    assert!(
        viewer
            .headers()
            .get("content-type")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .contains("text/html")
    );
    let html = viewer.text().await.unwrap();
    assert!(
        html.contains("<html") && html.contains("kino"),
        "unexpected viewer html"
    );

    // Ctrl-C ends it, also while an app or `kino watch` still listens to the stream.
    let interrupted = Command::new("kill")
        .args(["-INT", &child.id().to_string()])
        .status()
        .expect("send ctrl-c");
    assert!(interrupted.success());
    let asked = Instant::now();
    let ended = loop {
        match child.try_wait().expect("look at kino serve") {
            None if asked.elapsed() < Duration::from_secs(5) => {
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
            ended => break ended,
        }
    };
    let _ = child.kill();
    let _ = child.wait();
    assert_eq!(
        ended.and_then(|status| status.code()),
        Some(0),
        "ctrl-c did not end kino serve"
    );
    drop(stream);
}

#[test]
fn e2e_serve_beyond_this_mac_needs_an_owner_token() {
    let data = TempDir::new("serve-open");
    let mut child = Command::new(kino_bin())
        .args(["--data-dir", data.path().to_str().unwrap(), "serve"])
        .args(["--port", "0", "--cors-origin", "https://example.com"])
        .env("HOME", data.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn kino serve");
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .expect("read listening line");
    let _ = child.kill();
    let said = child.wait_with_output().expect("wait kino serve");
    assert_eq!(line, "", "it served without a token");
    let said = String::from_utf8_lossy(&said.stderr);
    assert!(said.contains("Set an owner token"), "{said}");
}

#[test]
fn e2e_flag_refusals_and_setup_dry_run_no_mutation() {
    let home = TempDir::new("cli-home");

    for (args, expected) in [
        (&["--at", "1.5"][..], "Unknown option \"--at\""),
        (&["inspect", "--at", "1.5"][..], "key=value"),
        (
            &["look", "frame", "--at", "1.5"][..],
            "kino look frame t=1.5",
        ),
    ] {
        let out = Command::new(kino_bin())
            .args(args)
            .env("HOME", home.path())
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "expected exit 2 for {args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(expected),
            "missing {expected:?} in stderr: {stderr}"
        );
    }

    let setup_out = Command::new(kino_bin())
        .args(["setup", "--dry-run"])
        .env("HOME", home.path())
        .env("KINO_SETUP_HOME", home.path())
        .output()
        .unwrap();
    assert_eq!(
        setup_out.status.code(),
        Some(0),
        "setup failed: {}",
        String::from_utf8_lossy(&setup_out.stderr)
    );
    assert!(String::from_utf8_lossy(&setup_out.stdout).contains("--dry-run: nothing changed"));
    assert!(
        fs::read_dir(home.path()).unwrap().next().is_none(),
        "setup --dry-run mutated temp HOME"
    );
}
