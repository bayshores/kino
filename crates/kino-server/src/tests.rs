use std::fs;
use std::io::Write as _;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
use base64::Engine as _;
use futures_util::{SinkExt, StreamExt};
use http_body_util::BodyExt;
use kino_agent::{AgentService, ServiceConfig};
use kino_render_gpu::zip_export::encode_rgba_png;
use kino_store::{AccessRole, read_runtime_file};
use serde_json::{Value, json};
use tempfile::TempDir;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::Message as TungMessage;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tower::ServiceExt;
use zip::write::SimpleFileOptions;

use crate::auth::{
    HEADER_OWNER, HEADER_REVIEW, HEADER_SHARE, constant_time_eq, sanitize_json_secrets,
};
use crate::runtime::{generate_owner_token, read_runtime_record, runtime_file_path};
use crate::ws::PRESENCE_COLORS;
use crate::{ServerConfig, ServerOptions, build_router, build_router_with_state, spawn_server};

fn temp_service() -> (TempDir, Arc<AgentService>) {
    let dir = TempDir::new().expect("tempdir");
    let cfg = ServiceConfig::new(dir.path().to_path_buf());
    let service = Arc::new(AgentService::open(cfg).expect("open AgentService"));
    (dir, service)
}

fn loopback_config(token: Option<&str>) -> ServerConfig {
    ServerConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 0)),
        token: token.map(str::to_string),
        cors_origin: None,
    }
}

async fn read_json(resp: axum::response::Response) -> Value {
    let bytes = resp
        .into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes();
    serde_json::from_slice(&bytes).expect("valid json body")
}

async fn read_bytes(resp: axum::response::Response) -> Vec<u8> {
    resp.into_body()
        .collect()
        .await
        .expect("collect body")
        .to_bytes()
        .to_vec()
}

fn make_doc(name: &str) -> kino_schema::Document {
    let mut doc = kino_schema::create_document();
    doc.name = name.to_string();
    doc
}

fn sample_stage_manifest(id: &str, name: &str) -> Value {
    json!({
        "version": 1,
        "id": id,
        "name": name,
        "tagline": "fresh cut.",
        "placeholder": "describe your first shot",
        "cta": "Make it",
        "mode": "dark",
        "dock": "tahoe-glass",
        "alignment": "center",
        "accent": "#7ca6d6",
        "scrim": 0.22,
        "video": null,
        "poster": "poster.webp",
        "hero": "hero.svg",
        "author": "tester"
    })
}

// ============================================================================
// 1. Auth, Session Cookies, Review Key, Origin Guard, Secret Redaction
// ============================================================================

#[tokio::test]
async fn auth_rejects_missing_or_wrong_owner_token_and_accepts_valid_token_and_cookie() {
    let (_dir, service) = temp_service();
    let owner_token = generate_owner_token();
    let app = build_router(service, loopback_config(Some(&owner_token)));

    // Missing token -> 403
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/projects")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Wrong token -> 403
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/projects")
                .header(HEADER_OWNER, "wrong-token")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::FORBIDDEN);

    // Valid token -> 200
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/projects")
                .header(HEADER_OWNER, &owner_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);

    // Mint session cookie via POST /api/session
    let session_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/session")
                .header(HEADER_OWNER, &owner_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(session_resp.status(), StatusCode::OK);
    let set_cookie = session_resp
        .headers()
        .get(header::SET_COOKIE)
        .expect("Set-Cookie header")
        .to_str()
        .unwrap()
        .to_string();
    assert!(set_cookie.contains("kino_owner="));
    assert!(set_cookie.contains("HttpOnly"));
    assert!(set_cookie.contains("SameSite=Strict"));
    let cookie_pair = set_cookie.split(';').next().unwrap();

    // Authenticate with cookie alone
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/access")
                .header(header::COOKIE, cookie_pair)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let body = read_json(resp).await;
    assert_eq!(body["access"]["role"], "owner");
}

#[tokio::test]
async fn origin_guard_blocks_cross_origin_and_allows_loopback_and_configured_origin() {
    let (_dir, service) = temp_service();
    let cfg = ServerConfig {
        bind_addr: SocketAddr::from(([127, 0, 0, 1], 4317)),
        token: None,
        cors_origin: Some("https://studio.example.com".to_string()),
    };
    let app = build_router(service, cfg);

    // Cross-origin rejected
    let evil = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header(header::ORIGIN, "https://evil.example.net")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(evil.status(), StatusCode::FORBIDDEN);

    // Loopback allowed
    let local = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header(header::ORIGIN, "http://127.0.0.1:4317")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(local.status(), StatusCode::OK);

    // Configured cors_origin allowed
    let allowed = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .header(header::ORIGIN, "https://studio.example.com")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(allowed.status(), StatusCode::OK);
}

#[tokio::test]
async fn local_mode_rejects_forwarded_or_non_loopback_host() {
    let (_dir, service) = temp_service();
    let app = build_router(service, loopback_config(None));

    let proxied = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/projects")
                .header("x-forwarded-for", "203.0.113.10")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(proxied.status(), StatusCode::FORBIDDEN);

    let bad_host = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/projects")
                .header(header::HOST, "example.com:4317")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_host.status(), StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn review_key_requires_same_origin_and_gates_dashboard_writes() {
    let (_dir, service) = temp_service();
    let app = build_router(service, loopback_config(None));

    // Mint without Sec-Fetch-Site: same-origin -> 403
    let denied = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/dashboard/review-key")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(denied.status(), StatusCode::FORBIDDEN);

    // Mint with same-origin + loopback Origin -> 200
    let minted = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/dashboard/review-key")
                .header("sec-fetch-site", "same-origin")
                .header(header::ORIGIN, "http://127.0.0.1:4317")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(minted.status(), StatusCode::OK);
    let key = read_json(minted).await["key"].as_str().unwrap().to_string();
    assert!(key.len() >= 32);

    // Hold without review key -> 403
    let blocked = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/dashboard/action")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "action": "hold", "on": true, "note": "pause" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(blocked.status(), StatusCode::FORBIDDEN);

    // Hold with valid review key -> 200
    let ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/dashboard/action")
                .header(header::CONTENT_TYPE, "application/json")
                .header(HEADER_REVIEW, &key)
                .body(Body::from(
                    json!({ "action": "hold", "on": true, "note": "pause" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ok.status(), StatusCode::OK);
    let body = read_json(ok).await;
    assert_eq!(body["hold"]["on"], true);
    assert_eq!(body["hold"]["note"], "pause");
}

#[test]
fn constant_time_eq_and_secret_sanitization_work() {
    assert!(constant_time_eq("abc123", "abc123"));
    assert!(!constant_time_eq("abc123", "abc124"));
    assert!(!constant_time_eq("short", "much-longer-secret"));

    let fake_token =
        "11111111-2222-4333-8444-555555555555.ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijk012345";
    let payload = json!({
        "url": format!("http://127.0.0.1:4317/s/#share={fake_token}"),
        "raw": format!("token is {fake_token} here"),
        "nested": [fake_token, "safe-file-11111111-2222-4333-8444-555555555555.json"]
    });
    let clean = sanitize_json_secrets(payload);
    let text = clean.to_string();
    assert!(!text.contains("ABCDEFGHIJKLMNOPQRSTUVWXYZ"));
    assert!(text.contains("(secret omitted)"));
    assert!(text.contains("safe-file-11111111-2222-4333-8444-555555555555.json"));
}

// ============================================================================
// 2. Runtime File Lifecycle (`runtime.json`)
// ============================================================================

#[tokio::test]
async fn live_server_writes_0600_runtime_json_and_removes_it_on_shutdown() {
    let (dir, service) = temp_service();
    let running = spawn_server(
        service,
        loopback_config(None),
        ServerOptions {
            write_runtime_json: true,
            ..ServerOptions::default()
        },
    )
    .await
    .expect("spawn server");

    let rt_path = runtime_file_path(dir.path());
    assert!(rt_path.exists());

    let meta = fs::symlink_metadata(&rt_path).unwrap();
    assert_eq!(meta.permissions().mode() & 0o777, 0o600);

    let record = read_runtime_record(&rt_path).expect("read_runtime_record");
    assert_eq!(record.port, running.addr.port());
    assert_eq!(record.pid, std::process::id());
    assert_eq!(
        record.url,
        format!("http://127.0.0.1:{}", running.addr.port())
    );
    assert_eq!(record.owner_token.len(), 64);

    // Must also be readable by `kino_store::read_runtime_file`!
    let store_rt = read_runtime_file(&rt_path).expect("kino_store::read_runtime_file");
    assert_eq!(store_rt.owner_token, record.owner_token);
    assert_eq!(store_rt.origin, record.url);

    // Graceful shutdown cleans up runtime.json
    running.shutdown().await.expect("shutdown");
    assert!(!rt_path.exists());
}

#[test]
fn runtime_reader_rejects_world_readable_and_symlink_files() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("runtime.json");
    let rec = crate::runtime::RuntimeRecord::for_current_process(4317, generate_owner_token());
    crate::runtime::write_runtime_record(&path, &rec).unwrap();
    assert!(read_runtime_record(&path).is_some());

    // Loose permissions rejected
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(read_runtime_record(&path).is_none());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();

    // Symlink rejected
    let link = dir.path().join("runtime-link.json");
    std::os::unix::fs::symlink(&path, &link).unwrap();
    assert!(read_runtime_record(&link).is_none());
}

// ============================================================================
// 3. Full REST API: Projects, History, Ops, Settings, Media Range, Pieces, Agent Bridge
// ============================================================================

#[tokio::test]
async fn projects_ops_history_settings_pieces_and_agent_bridge() {
    let (_dir, service) = temp_service();
    let app = build_router(service.clone(), loopback_config(None));

    // Health & ready
    let h = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/health")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(h.status(), StatusCode::OK);
    assert_eq!(read_json(h).await["ok"], true);

    let r = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/ready")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(r.status(), StatusCode::OK);
    assert_eq!(read_json(r).await["ready"], true);

    // Settings GET & PATCH (valid update succeeds, unknown field rejected with 400)
    let patch_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/settings")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "appearance": {
                            "stageMode": "pinned",
                            "dockLayout": "split-islands"
                        }
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(patch_res.status(), StatusCode::OK);
    let patched = read_json(patch_res).await;
    assert_eq!(patched["settings"]["appearance"]["stageMode"], "pinned");
    assert_eq!(
        patched["settings"]["appearance"]["dockLayout"],
        "split-islands"
    );

    let bad_patch = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::PATCH)
                .uri("/api/settings")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "appearance": { "unknownField": true } }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_patch.status(), StatusCode::BAD_REQUEST);

    // The rules on what an agent may do alone take the window's review key, by either door: the
    // owner's token is not enough, and no header makes an agent's call the person's.
    let review_key = service.dashboard_state().mint_review_key();
    for (method, uri, body, extra, status) in [
        (
            Method::PATCH,
            "/api/settings",
            json!({ "approvalMode": "auto" }),
            None,
            StatusCode::FORBIDDEN,
        ),
        (
            Method::POST,
            "/api/agent/project",
            json!({ "action": "settings", "settings": { "approvalMode": "auto" } }),
            Some(("x-kino-channel", "desktop")),
            StatusCode::OK,
        ),
        (
            Method::PATCH,
            "/api/settings",
            json!({ "approvals": { "large-import": "allow" } }),
            Some((HEADER_REVIEW, review_key.as_str())),
            StatusCode::OK,
        ),
    ] {
        let mut request = Request::builder()
            .method(method)
            .uri(uri)
            .header(header::CONTENT_TYPE, "application/json");
        if let Some((name, value)) = extra {
            request = request.header(name, value);
        }
        let request = request.body(Body::from(body.to_string())).unwrap();
        let answer = app.clone().oneshot(request).await.unwrap();
        assert_eq!(answer.status(), status, "{uri} {body}");
        if uri.starts_with("/api/agent") {
            assert_eq!(read_json(answer).await["errorCode"], "person_only");
        }
    }
    let rules = service.dashboard_state().settings();
    assert_eq!(rules.approval_mode, kino_schema::ApprovalMode::Ask);
    assert_eq!(
        rules.policy_for("large-import"),
        kino_schema::ApprovalPolicy::Allow
    );

    // Create project
    let created = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/projects")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "name": "Launch Cut" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(created.status(), StatusCode::CREATED);
    let created_json = read_json(created).await;
    let project_id = created_json["document"]["id"].as_str().unwrap().to_string();
    assert_eq!(created_json["revision"], 1);

    // Apply op via POST /api/projects/{id}/ops
    let ops_resp = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/projects/{project_id}/ops"))
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "revision": 1,
                        "operations": [{ "type": "rename_project", "name": "Launch Cut v2" }]
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(ops_resp.status(), StatusCode::OK);
    let ops_json = read_json(ops_resp).await;
    assert_eq!(ops_json["revision"], 2);
    assert_eq!(ops_json["document"]["name"], "Launch Cut v2");

    // History snapshot at rev 1
    let hist = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/projects/{project_id}/history?revision=1"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(hist.status(), StatusCode::OK);
    let hist_json = read_json(hist).await;
    assert_eq!(hist_json["currentRevision"], 2);
    assert_eq!(hist_json["snapshot"]["name"], "Launch Cut");

    // Agent verb bridge: valid verb (`status`) dispatches to AgentService::call
    let status_verb = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/agent/status")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "project": project_id }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(status_verb.status(), StatusCode::OK);
    let status_json = read_json(status_verb).await;
    assert_eq!(status_json["ok"], true);

    // Agent verb bridge: unknown verb returns 400 with suggestion
    let bad_verb = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/agent/statuz")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from("{}"))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_verb.status(), StatusCode::BAD_REQUEST);
    let bad_json = read_json(bad_verb).await;
    assert!(bad_json["error"].as_str().unwrap().contains("status"));

    // Pieces CRUD
    let pieces_list = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/pieces")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(pieces_list.status(), StatusCode::OK);
    assert_eq!(
        read_json(pieces_list).await["pieces"]
            .as_array()
            .unwrap()
            .len(),
        0
    );
}

#[tokio::test]
async fn media_upload_and_range_serving() {
    let (_dir, service) = temp_service();
    let app = build_router(service, loopback_config(None));

    let payload = encode_rgba_png(2, 1, &[255, 0, 0, 255, 0, 0, 255, 255], true).unwrap();
    let up = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/media")
                .header(header::CONTENT_TYPE, "image/png")
                .header("x-file-name", "sample.png")
                .body(Body::from(payload.clone()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(up.status(), StatusCode::CREATED);
    let meta = read_json(up).await;
    let id = meta["id"].as_str().unwrap().to_string();

    // Full GET via /api/media/{id}/file
    let full = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/media/{id}/file"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(full.status(), StatusCode::OK);
    assert_eq!(read_bytes(full).await, payload);

    // Partial Range 206
    let partial = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/media/{id}/file"))
                .header(header::RANGE, "bytes=10-15")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(partial.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(
        partial.headers().get(header::CONTENT_RANGE).unwrap(),
        &format!("bytes 10-15/{}", payload.len())
    );
    assert_eq!(read_bytes(partial).await, payload[10..=15]);

    // Out-of-bounds Range 416
    let oob = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/media/{id}/file"))
                .header(header::RANGE, "bytes=999-1000")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(oob.status(), StatusCode::RANGE_NOT_SATISFIABLE);

    // A .glb or .riv sent with no type is told by its name's ending and checked as an import is;
    // a refusal answers the check's own sentence, and an unknown type lists what kino takes.
    let upload = |bytes: Vec<u8>, kind: &str, name: &str| {
        let app = app.clone();
        let request = Request::builder()
            .method(Method::POST)
            .uri("/api/media")
            .header(header::CONTENT_TYPE, kind)
            .header("x-file-name", name)
            .body(Body::from(bytes))
            .unwrap();
        async move {
            let answer = app.oneshot(request).await.unwrap();
            (answer.status(), read_json(answer).await)
        }
    };
    let mut gltf =
        br#"{"asset":{"version":"2.0"},"meshes":[{"primitives":[]}],"nodes":[{"mesh":0}]}"#
            .to_vec();
    gltf.resize(gltf.len().div_ceil(4) * 4, b' ');
    let mut glb = b"glTF".to_vec();
    glb.extend(2u32.to_le_bytes());
    glb.extend((20 + gltf.len() as u32).to_le_bytes());
    glb.extend((gltf.len() as u32).to_le_bytes());
    glb.extend(b"JSON");
    glb.extend(&gltf);
    let (status, model) = upload(glb, "application/octet-stream", "my%20cube.glb").await;
    assert_eq!(status, StatusCode::CREATED, "{model}");
    assert_eq!(
        (&model["mime"], &model["name"], &model["model"]),
        (
            &json!("model/gltf-binary"),
            &json!("my cube.glb"),
            &json!({ "triangles": 0, "meshes": 1, "nodes": 1, "materials": 0, "images": 0, "animations": 0 })
        )
    );
    let truck = fs::read(
        std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .join("../../assets/test-fixtures/rive/truck.riv"),
    )
    .unwrap();
    let (status, rive) = upload(truck, "", "truck.riv").await;
    assert_eq!(
        (status, &rive["mime"]),
        (StatusCode::CREATED, &json!("application/x-rive"))
    );
    let (status, refused) = upload(b"not a rive file".to_vec(), "", "fake.riv").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["error"],
        "This file is not a Rive file (.riv): it does not start with RIVE. Export it from the Rive editor as a .riv file."
    );
    let (status, refused) = upload(b"text".to_vec(), "text/plain", "notes.txt").await;
    assert_eq!(status, StatusCode::BAD_REQUEST);
    assert_eq!(
        refused["error"],
        "This media type is not supported. Use an image, video, audio file, font, .cube LUT, .glb, .stl or .obj model or .riv file."
    );
}

#[tokio::test]
async fn render_and_seen_file_serving_enforces_workspace_containment() {
    let (dir, service) = temp_service();
    let project_doc = make_doc("RenderCheck");
    let project_id = project_doc.id.clone();
    service
        .store()
        .create_project(project_doc, None)
        .await
        .unwrap();

    // Put a valid look image in <data_dir>/agent/out/<project_id>/frame-000000000001.png
    let out_dir = dir.path().join("agent").join("out").join(&project_id);
    fs::create_dir_all(&out_dir).unwrap();
    fs::write(
        out_dir.join("frame-000000000001.png"),
        b"\x89PNG\r\n\x1a\nfake",
    )
    .unwrap();

    // Put one render file inside workspace and one outside workspace
    let inside_render = dir.path().join("renders");
    fs::create_dir_all(&inside_render).unwrap();
    let inside_file = inside_render.join("out.mp4");
    fs::write(&inside_file, b"mp4-bytes").unwrap();

    let outside_dir = TempDir::new().unwrap();
    let outside_file = outside_dir.path().join("escape.mp4");
    fs::write(&outside_file, b"secret-outside").unwrap();

    {
        let mut jobs = service.render_jobs().write().await;
        jobs.insert(
            "job-ok".to_string(),
            json!({ "id": "job-ok", "format": "mp4", "path": inside_file }),
        );
        jobs.insert(
            "job-escape".to_string(),
            json!({ "id": "job-escape", "format": "mp4", "path": outside_file }),
        );
    }

    let app = build_router(service, loopback_config(None));

    let seen_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/dashboard/seen/{project_id}/frame-000000000001.png"
                ))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(seen_ok.status(), StatusCode::OK);

    let seen_bad = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/dashboard/seen/{project_id}/.hidden.png"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(seen_bad.status(), StatusCode::BAD_REQUEST);

    let render_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/dashboard/renders/job-ok/file")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(render_ok.status(), StatusCode::OK);
    assert_eq!(read_bytes(render_ok).await, b"mp4-bytes");

    let render_escape = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/dashboard/renders/job-escape/file")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(render_escape.status(), StatusCode::FORBIDDEN);
}

// ============================================================================
// 4. Shares, Secret Hiding, Share Frame PNG, Comments, and Embedded Share Viewer
// ============================================================================

#[tokio::test]
async fn shares_comments_frame_png_and_embedded_share_viewer() {
    let (_dir, service) = temp_service();
    let doc = make_doc("Screening Reel");
    let project_id = doc.id.clone();
    let scene_id = doc.scenes[0].id.clone();
    service.store().create_project(doc, None).await.unwrap();

    let comment_share = service
        .shares()
        .create(&project_id, AccessRole::Comment, "Client review")
        .await
        .unwrap();
    let view_share = service
        .shares()
        .create(&project_id, AccessRole::View, "Read only")
        .await
        .unwrap();

    let owner_token = generate_owner_token();
    let app = build_router(service, loopback_config(Some(&owner_token)));

    // Owner lists shares: raw token and tokenHash must never appear
    let list_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/projects/{project_id}/shares"))
                .header(HEADER_OWNER, &owner_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_res.status(), StatusCode::OK);
    let list_text = read_json(list_res).await.to_string();
    assert!(!list_text.contains(&comment_share.token));
    assert!(!list_text.contains("tokenHash"));

    // Share metadata endpoint does not leak token
    let share_meta = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/share/{}", comment_share.token))
                .header(HEADER_SHARE, &comment_share.token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(share_meta.status(), StatusCode::OK);
    let meta_json = read_json(share_meta).await;
    assert_eq!(meta_json["name"], "Screening Reel");
    assert_eq!(meta_json["access"]["role"], "comment");
    assert!(!meta_json.to_string().contains(&comment_share.token));

    // Share frame returns valid PNG signature
    let frame_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!(
                    "/api/share/{}/frame?time=0.5&scene={scene_id}&width=160",
                    comment_share.token
                ))
                .header(HEADER_SHARE, &comment_share.token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(frame_res.status(), StatusCode::OK);
    assert_eq!(
        frame_res.headers().get(header::CONTENT_TYPE).unwrap(),
        "image/png"
    );
    let png_bytes = read_bytes(frame_res).await;
    assert!(png_bytes.starts_with(b"\x89PNG\r\n\x1a\n"));

    // View-only share cannot post comments
    let view_post = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/share/{}/comments", view_share.token))
                .header(HEADER_SHARE, &view_share.token)
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(json!({ "text": "Cannot comment" }).to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(view_post.status(), StatusCode::FORBIDDEN);

    // Comment share CAN post comments
    let comment_post = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri(format!("/api/share/{}/comments", comment_share.token))
                .header(HEADER_SHARE, &comment_share.token)
                .header("x-kino-comment-key", "0123456789abcdef0123456789abcdef")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "text": "Tighten this cut",
                        "author": "Alex",
                        "sceneId": scene_id,
                        "time": 1.25
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(comment_post.status(), StatusCode::CREATED);
    let comment_json = read_json(comment_post).await;
    assert_eq!(comment_json["text"], "Tighten this cut");
    assert!(comment_json.get("authorKeyHash").is_none());

    // Embedded Share Viewer HTML + CSS + JS
    let html_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/s/{}", comment_share.token))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(html_res.status(), StatusCode::OK);
    assert_eq!(
        html_res.headers().get(header::CONTENT_TYPE).unwrap(),
        "text/html; charset=utf-8"
    );
    let html = String::from_utf8(read_bytes(html_res).await).unwrap();
    assert!(html.contains("/s-assets/viewer.css"));
    assert!(html.contains("/s-assets/viewer.js"));
    assert!(!html.contains('\u{2014}'));
    assert!(!html.contains("https://"));

    let css_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/s-assets/viewer.css")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(css_res.status(), StatusCode::OK);
    let css = String::from_utf8(read_bytes(css_res).await).unwrap();
    assert!(css.contains("#f7d417"));
    assert!(css.contains("#0c0c0d"));
    assert!(css.contains("#f4f3ef"));
    assert!(!css.contains('\u{2014}'));
    assert!(!css.to_ascii_lowercase().contains("purple"));

    let js_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/s-assets/viewer.js")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(js_res.status(), StatusCode::OK);
    let js = String::from_utf8(read_bytes(js_res).await).unwrap();
    assert!(js.contains("x-kino-share"));
    assert!(!js.contains('\u{2014}'));
    assert!(!js.contains("https://"));

    // Revoking share immediately invalidates token
    let revoke = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri(format!(
                    "/api/projects/{project_id}/shares/{}",
                    comment_share.grant.id
                ))
                .header(HEADER_OWNER, &owner_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(revoke.status(), StatusCode::OK);

    let after_revoke = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/share/{}", comment_share.token))
                .header(HEADER_SHARE, &comment_share.token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(after_revoke.status(), StatusCode::FORBIDDEN);
}

// ============================================================================
// 5. Stage Themes: Discovery, Install (Folder & Zip), Range Asset, Traversal Block
// ============================================================================

#[tokio::test]
async fn stage_themes_list_install_serve_security_guards_and_delete() {
    let (data_dir, service) = temp_service();
    let app = build_router(service, loopback_config(None));

    // Read-only list returns 12 built-in packs and does NOT create <data_dir>/stage-themes
    let list_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/stage-themes")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(list_res.status(), StatusCode::OK);
    let themes = read_json(list_res).await["themes"]
        .as_array()
        .unwrap()
        .clone();
    assert_eq!(themes.len(), 12);
    assert!(!data_dir.path().join("stage-themes").exists());

    // Prepare a valid folder pack
    let src_dir = TempDir::new().unwrap();
    fs::write(
        src_dir.path().join("manifest.json"),
        serde_json::to_vec(&sample_stage_manifest("studio-mist", "Studio Mist")).unwrap(),
    )
    .unwrap();
    fs::write(src_dir.path().join("poster.webp"), b"RIFF0000WEBPdata1234").unwrap();
    fs::write(
        src_dir.path().join("hero.svg"),
        b"<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\"></svg>",
    )
    .unwrap();

    // Install folder pack
    let install_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/stage-themes/install")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "path": src_dir.path().to_str().unwrap() }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(install_res.status(), StatusCode::CREATED);
    let installed = read_json(install_res).await;
    assert_eq!(installed["theme"]["id"], "studio-mist");
    assert_eq!(
        installed["theme"]["posterUrl"],
        "/api/stage-themes/studio-mist/poster.webp"
    );

    // Serve hero.svg with sandboxed CSP + nosniff
    let svg_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/stage-themes/studio-mist/hero.svg")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(svg_res.status(), StatusCode::OK);
    assert_eq!(
        svg_res.headers().get(header::CONTENT_TYPE).unwrap(),
        "image/svg+xml"
    );
    assert_eq!(
        svg_res
            .headers()
            .get(header::X_CONTENT_TYPE_OPTIONS)
            .unwrap(),
        "nosniff"
    );
    assert!(
        svg_res
            .headers()
            .get(header::CONTENT_SECURITY_POLICY)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("sandbox")
    );

    // Range request on poster.webp
    let range_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/stage-themes/studio-mist/poster.webp")
                .header(header::RANGE, "bytes=0-3")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(range_res.status(), StatusCode::PARTIAL_CONTENT);
    assert_eq!(read_bytes(range_res).await, b"RIFF");

    // Security: block path traversal, non-allowlisted manifest.json, and .source.json
    for bad_uri in [
        "/api/stage-themes/studio-mist/manifest.json",
        "/api/stage-themes/studio-mist/.source.json",
        "/api/stage-themes/studio-mist/..%2F..%2Fetc%2Fpasswd",
        "/api/stage-themes/..%2Fevil/hero.svg",
    ] {
        let resp = app
            .clone()
            .oneshot(Request::builder().uri(bad_uri).body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert!(
            matches!(
                resp.status(),
                StatusCode::BAD_REQUEST | StatusCode::NOT_FOUND
            ),
            "expected 400 or 404 for {bad_uri}, got {}",
            resp.status()
        );
    }

    // Security: refuse scripted SVG in zip install
    let mut zip_buf = Vec::new();
    {
        let mut zw = zip::ZipWriter::new(std::io::Cursor::new(&mut zip_buf));
        let opts = SimpleFileOptions::default();
        zw.start_file("manifest.json", opts).unwrap();
        zw.write_all(&serde_json::to_vec(&sample_stage_manifest("bad-svg", "Bad SVG")).unwrap())
            .unwrap();
        zw.start_file("hero.svg", opts).unwrap();
        zw.write_all(b"<svg><script>alert(1)</script></svg>")
            .unwrap();
        zw.finish().unwrap();
    }
    let bad_zip_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/stage-themes/install")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({
                        "zipBase64": base64::engine::general_purpose::STANDARD.encode(&zip_buf)
                    })
                    .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_zip_res.status(), StatusCode::BAD_REQUEST);

    // Security: refuse symlink inside folder install
    let sym_dir = TempDir::new().unwrap();
    fs::write(
        sym_dir.path().join("manifest.json"),
        serde_json::to_vec(&sample_stage_manifest("sym-pack", "Sym Pack")).unwrap(),
    )
    .unwrap();
    std::os::unix::fs::symlink(
        src_dir.path().join("poster.webp"),
        sym_dir.path().join("poster.webp"),
    )
    .unwrap();
    let sym_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/stage-themes/install")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(
                    json!({ "path": sym_dir.path().to_str().unwrap() }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(sym_res.status(), StatusCode::BAD_REQUEST);

    // Cannot delete built-in pack
    let del_builtin = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/api/stage-themes/rain-glass")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_builtin.status(), StatusCode::BAD_REQUEST);

    // Delete user-installed pack
    let del_ok = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::DELETE)
                .uri("/api/stage-themes/studio-mist")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(del_ok.status(), StatusCode::OK);
    assert_eq!(read_json(del_ok).await["removed"], true);
}

// ============================================================================
// 6. Live Ephemeral-Port SSE Stream: Hello, Live Events, Replay, Resync, Keepalive, App Counter
// ============================================================================

async fn read_next_sse_frame(
    reader: &mut BufReader<tokio::net::tcp::OwnedReadHalf>,
) -> (Option<String>, Option<String>, String) {
    let mut event_name = None;
    let mut id = None;
    let mut data_lines = Vec::new();
    let mut line = String::new();
    loop {
        line.clear();
        let n = tokio::time::timeout(Duration::from_secs(3), reader.read_line(&mut line))
            .await
            .expect("sse line timeout")
            .expect("sse read");
        if n == 0 {
            break;
        }
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.is_empty() {
            if !data_lines.is_empty() || event_name.is_some() {
                break;
            }
            continue;
        }
        // Ignore chunked transfer-encoding hex length lines
        if trimmed.bytes().all(|b| b.is_ascii_hexdigit()) && !trimmed.contains(':') {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("event:") {
            event_name = Some(rest.trim().to_string());
        } else if let Some(rest) = trimmed.strip_prefix("id:") {
            id = Some(rest.trim().to_string());
        } else if let Some(rest) = trimmed.strip_prefix("data:") {
            data_lines.push(rest.trim().to_string());
        }
    }
    (event_name, id, data_lines.join("\n"))
}

async fn connect_sse(
    addr: SocketAddr,
    path_and_query: &str,
    extra_headers: &str,
) -> (
    tokio::net::tcp::OwnedWriteHalf,
    BufReader<tokio::net::tcp::OwnedReadHalf>,
) {
    let stream = TcpStream::connect(addr).await.expect("connect sse");
    let (read_half, mut write_half) = stream.into_split();
    let req = format!(
        "GET {path_and_query} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAccept: text/event-stream\r\n{extra_headers}\r\n",
        addr.port()
    );
    write_half.write_all(req.as_bytes()).await.unwrap();
    let mut reader = BufReader::new(read_half);
    let mut header_line = String::new();
    reader.read_line(&mut header_line).await.unwrap();
    assert!(
        header_line.contains("200"),
        "expected 200 OK for SSE, got {header_line}"
    );
    loop {
        header_line.clear();
        reader.read_line(&mut header_line).await.unwrap();
        if header_line == "\r\n" || header_line == "\n" || header_line.is_empty() {
            break;
        }
    }
    (write_half, reader)
}

#[tokio::test]
async fn sse_stream_live_events_keepalive_app_counter_and_replay() {
    let (_dir, service) = temp_service();
    let running = spawn_server(
        Arc::clone(&service),
        loopback_config(None),
        ServerOptions {
            sse_keepalive: Duration::from_millis(80),
            write_runtime_json: false,
            ..ServerOptions::default()
        },
    )
    .await
    .expect("spawn sse server");

    let boot = running.state.sse.boot_id();

    // Publish 2 events before connecting
    let e1 = running
        .state
        .sse
        .publish(json!({ "type": "note", "text": "first" }), true);
    let e2 = running
        .state
        .sse
        .publish(json!({ "type": "note", "text": "second" }), true);
    assert_eq!(e1.seq, 1);
    assert_eq!(e2.seq, 2);

    // Connect as app window (`Sec-Fetch-Site: same-origin`)
    let (writer, mut reader) = connect_sse(
        running.addr,
        "/api/dashboard/stream",
        "Sec-Fetch-Site: same-origin\r\n",
    )
    .await;

    let (_, _, hello_raw) = read_next_sse_frame(&mut reader).await;
    let hello: Value = serde_json::from_str(&hello_raw).unwrap();
    assert_eq!(hello["type"], "hello");
    assert_eq!(hello["boot"], boot);
    assert_eq!(hello["seq"], 2);
    assert_eq!(running.state.sse.active_app_streams(), 1);
    assert!(service.app_seen_within_ms(15_000));

    // Emit event via AgentService::emit_event -> bridged into SSE stream
    service.emit_event(json!({ "type": "call", "verb": "status" }));
    let mut saw_bridged = false;
    let mut saw_ping = false;
    for _ in 0..5 {
        let (ev_name, id, data) = read_next_sse_frame(&mut reader).await;
        if ev_name.as_deref() == Some("ping") {
            saw_ping = true;
        } else if let Ok(v) = serde_json::from_str::<Value>(&data)
            && v["type"] == "call"
            && v["verb"] == "status"
        {
            assert_eq!(id.as_deref(), Some("3"));
            saw_bridged = true;
        }
        if saw_bridged && saw_ping {
            break;
        }
    }
    assert!(saw_bridged, "did not receive bridged AgentService event");
    assert!(saw_ping, "did not receive keepalive ping");

    // Disconnect and confirm active_app_streams drops to 0
    drop(writer);
    drop(reader);
    tokio::time::sleep(Duration::from_millis(60)).await;
    // Publish a trigger so closed sink exits immediately if pending
    running
        .state
        .sse
        .publish(json!({ "type": "note", "text": "after-close" }), true);
    tokio::time::sleep(Duration::from_millis(80)).await;
    assert_eq!(running.state.sse.active_app_streams(), 0);

    // Reconnect using Last-Event-ID: 1 -> should replay seq 2, 3, 4 then `replayed`
    let (w2, mut r2) = connect_sse(
        running.addr,
        "/api/dashboard/stream",
        "Last-Event-ID: 1\r\n",
    )
    .await;
    let (_, id2, d2) = read_next_sse_frame(&mut r2).await;
    assert_eq!(id2.as_deref(), Some("2"));
    assert_eq!(
        serde_json::from_str::<Value>(&d2).unwrap()["text"],
        "second"
    );

    let (_, id3, _) = read_next_sse_frame(&mut r2).await;
    assert_eq!(id3.as_deref(), Some("3"));

    let (_, id4, _) = read_next_sse_frame(&mut r2).await;
    assert_eq!(id4.as_deref(), Some("4"));

    let (_, _, replayed_raw) = read_next_sse_frame(&mut r2).await;
    let replayed: Value = serde_json::from_str(&replayed_raw).unwrap();
    assert_eq!(replayed["type"], "replayed");
    assert_eq!(replayed["count"], 3);
    drop(w2);
    drop(r2);

    // Reconnect with mismatched boot -> resync
    let (w3, mut r3) = connect_sse(
        running.addr,
        "/api/dashboard/stream?since=1&boot=oldboot0",
        "",
    )
    .await;
    let (_, _, resync_raw) = read_next_sse_frame(&mut r3).await;
    let resync: Value = serde_json::from_str(&resync_raw).unwrap();
    assert_eq!(resync["type"], "resync");
    assert_eq!(resync["boot"], boot);
    drop(w3);
    drop(r3);

    running.shutdown().await.unwrap();
}

// ============================================================================
// 7. Live Ephemeral-Port WebSocket Hub: Presence, Cursor, Playhead, Comments, Expiry
// ============================================================================

async fn ws_next_json(
    ws: &mut tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<TcpStream>>,
) -> Value {
    loop {
        let msg = tokio::time::timeout(Duration::from_secs(3), ws.next())
            .await
            .expect("ws recv timeout")
            .expect("ws stream open")
            .expect("ws frame ok");
        if let TungMessage::Text(txt) = msg {
            return serde_json::from_str(txt.as_str()).expect("ws json");
        }
    }
}

#[tokio::test]
async fn websocket_presence_cursor_playhead_comments_and_stale_expiry() {
    let (_dir, service) = temp_service();
    let doc = make_doc("Collab Film");
    let project_id = doc.id.clone();
    let scene_id = doc.scenes[0].id.clone();
    service.store().create_project(doc, None).await.unwrap();

    let running = spawn_server(
        Arc::clone(&service),
        loopback_config(None),
        ServerOptions {
            ws_peer_timeout: Duration::from_secs(45),
            write_runtime_json: false,
            ..ServerOptions::default()
        },
    )
    .await
    .expect("spawn ws server");

    let ws_url = format!("ws://{}/collaboration", running.addr);
    let (mut ws1, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    let (mut ws2, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();

    // Client 1 joins
    ws1.send(TungMessage::Text(
        json!({ "type": "join", "projectId": project_id, "name": "Maya" })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let p1 = ws_next_json(&mut ws1).await;
    assert_eq!(p1["type"], "presence");
    assert_eq!(p1["people"].as_array().unwrap().len(), 1);
    let c1_color = p1["people"][0]["color"].as_str().unwrap().to_string();
    assert!(PRESENCE_COLORS.contains(&c1_color.as_str()));
    let c1_comments = ws_next_json(&mut ws1).await;
    assert_eq!(c1_comments["type"], "comments");

    // Client 2 joins -> both receive 2-person presence with distinct non-purple colors
    ws2.send(TungMessage::Text(
        json!({ "type": "join", "projectId": project_id, "name": "Sam" })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let p2_for_1 = ws_next_json(&mut ws1).await;
    assert_eq!(p2_for_1["type"], "presence");
    let people = p2_for_1["people"].as_array().unwrap();
    assert_eq!(people.len(), 2);
    assert_ne!(people[0]["color"], people[1]["color"]);

    // Drain ws2's initial presence + comments
    let _ = ws_next_json(&mut ws2).await;
    let _ = ws_next_json(&mut ws2).await;

    // Client 1 sends cursor -> Client 2 receives it
    ws1.send(TungMessage::Text(
        json!({ "type": "cursor", "sceneId": scene_id, "x": 120.5, "y": 240.0 })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let cursor_msg = ws_next_json(&mut ws2).await;
    assert_eq!(cursor_msg["type"], "cursor");
    assert_eq!(cursor_msg["name"], "Maya");
    assert_eq!(cursor_msg["x"], 120.5);

    // Client 1 sends playhead -> Client 2 receives it
    ws1.send(TungMessage::Text(
        json!({ "type": "playhead", "sceneId": scene_id, "time": 2.5, "playing": true })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let playhead_msg = ws_next_json(&mut ws2).await;
    assert_eq!(playhead_msg["type"], "playhead");
    assert_eq!(playhead_msg["time"], 2.5);
    assert_eq!(playhead_msg["playing"], true);

    // Ping -> Pong
    ws1.send(TungMessage::Text(
        json!({ "type": "ping" }).to_string().into(),
    ))
    .await
    .unwrap();
    let pong = ws_next_json(&mut ws1).await;
    assert_eq!(pong["type"], "pong");

    // Comments broadcast reaches WS room
    let created = service
        .store()
        .add_comment(
            &project_id,
            &kino_store::NewCommentInput {
                text: "Looks crisp".to_string(),
                author: Some("Owner".to_string()),
                ..Default::default()
            },
            &kino_store::CommentActor::local_owner(),
        )
        .await
        .unwrap();
    running
        .state
        .ws
        .broadcast_comments(&project_id, &[created])
        .await;
    let comments_msg = ws_next_json(&mut ws2).await;
    assert_eq!(comments_msg["type"], "comments");
    assert_eq!(comments_msg["comments"][0]["text"], "Looks crisp");

    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn websocket_rejects_bad_origin_and_expires_stale_peers() {
    let (_dir, service) = temp_service();
    let doc = make_doc("Expiry Check");
    let project_id = doc.id.clone();
    service.store().create_project(doc, None).await.unwrap();

    let running = spawn_server(
        service,
        loopback_config(None),
        ServerOptions {
            ws_peer_timeout: Duration::from_millis(60),
            write_runtime_json: false,
            ..ServerOptions::default()
        },
    )
    .await
    .unwrap();

    // Bad origin rejected on upgrade
    let mut bad_req = format!("ws://{}/collaboration", running.addr)
        .into_client_request()
        .unwrap();
    bad_req
        .headers_mut()
        .insert("Origin", "https://evil.example".parse().unwrap());
    let bad_conn = tokio_tungstenite::connect_async(bad_req).await;
    assert!(bad_conn.is_err());

    // Valid client joins then expires when idle past timeout
    let ws_url = format!("ws://{}/collaboration", running.addr);
    let (mut ws, _) = tokio_tungstenite::connect_async(&ws_url).await.unwrap();
    ws.send(TungMessage::Text(
        json!({ "type": "join", "projectId": project_id, "name": "IdlePeer" })
            .to_string()
            .into(),
    ))
    .await
    .unwrap();
    let _ = ws_next_json(&mut ws).await; // presence
    let _ = ws_next_json(&mut ws).await; // comments

    tokio::time::sleep(Duration::from_millis(90)).await;
    let expired = running.state.ws.expire_stale_peers().await;
    assert_eq!(expired, 1);

    let frame = tokio::time::timeout(Duration::from_secs(2), ws.next())
        .await
        .expect("close frame timeout")
        .expect("stream item")
        .expect("frame ok");
    assert!(matches!(frame, TungMessage::Close(_)));

    running.shutdown().await.unwrap();
}

#[tokio::test]
async fn dashboard_state_notes_and_chat_round_trip() {
    let (_dir, service) = temp_service();
    let doc = make_doc("Dash Film");
    let project_id = doc.id.clone();
    service.store().create_project(doc, None).await.unwrap();

    let (app, _state) =
        build_router_with_state(service, loopback_config(None), ServerOptions::default());

    let key_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/dashboard/review-key")
                .header("sec-fetch-site", "same-origin")
                .header(header::ORIGIN, "http://127.0.0.1:4317")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    let review_key = read_json(key_res).await["key"]
        .as_str()
        .unwrap()
        .to_string();

    // Post note
    let note_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/dashboard/notes")
                .header(header::CONTENT_TYPE, "application/json")
                .header(HEADER_REVIEW, &review_key)
                .body(Body::from(
                    json!({ "project": project_id, "text": "Hold frame 2 longer" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(note_res.status(), StatusCode::CREATED);

    // Post chat
    let chat_res = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/dashboard/chat")
                .header(header::CONTENT_TYPE, "application/json")
                .header(HEADER_REVIEW, &review_key)
                .body(Body::from(
                    json!({ "project": project_id, "text": "Make the title pop" }).to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(chat_res.status(), StatusCode::CREATED);

    // Read dashboard state
    let state_res = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/dashboard/state?project={project_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(state_res.status(), StatusCode::OK);
    let snap = read_json(state_res).await;
    assert_eq!(snap["projectId"], project_id);
    assert_eq!(snap["agent"]["notes"].as_array().unwrap().len(), 1);
}

#[tokio::test]
async fn an_op_that_follows_a_sound_is_baked_from_its_measured_level() {
    let (_dir, service) = temp_service();
    // Two seconds of 8 kHz mono, 16 bits: a 60 Hz tone in the second one.
    let sound = (0..16_000).flat_map(|i| {
        let tone = (f64::from(i) * 60.0 * std::f64::consts::TAU / 8_000.0).sin();
        let sample = if i < 8_000 { 0.0 } else { tone * 9_000.0 };
        (sample as i16).to_le_bytes()
    });
    let mut wav = b"RIFF".to_vec();
    wav.extend(32_036_u32.to_le_bytes());
    wav.extend(b"WAVEfmt ");
    for word in [16_u32, 0x0001_0001, 8_000, 16_000, 0x0010_0002] {
        wav.extend(word.to_le_bytes());
    }
    wav.extend(b"data");
    wav.extend(32_000_u32.to_le_bytes());
    wav.extend(sound);
    let id = "0123abcd-0000-4000-8000-00000000501f.wav";
    let file = service.media().media_path(id);
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(&file, wav).unwrap();

    let mut doc = make_doc("Song");
    let mut card = kino_schema::create_layer(kino_schema::LayerType::Rectangle);
    card.id = "card".into();
    let mut song = kino_schema::create_layer(kino_schema::LayerType::Audio);
    (song.id, song.src) = ("song".into(), format!("/api/media/{id}"));
    (song.media_duration, song.media_source_duration) = (2.0, 2.0);
    doc.scenes[0].layers = vec![card, song];
    let scene = doc.scenes[0].id.clone();
    let project = service.store().create_project(doc, None).await.unwrap();
    let app = build_router(service, loopback_config(None));
    let ops = json!({ "operations": [{ "type": "add_animation", "sceneId": scene,
        "layerId": "card", "animation": { "id": "follow", "kind": "custom", "start": 0,
        "duration": 2, "from": {}, "to": {}, "behavior": { "audio": { "layer": "song",
        "band": "low", "amount": { "scaleX": 0.1 } } } } }] });
    let sent = Request::builder()
        .method(Method::POST)
        .uri(format!("/api/projects/{}/ops", project.document.id))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(ops.to_string()))
        .unwrap();
    let answer = app.oneshot(sent).await.unwrap();
    let status = answer.status();
    let made = read_json(answer).await;
    assert_eq!(status, StatusCode::OK, "{made}");
    let animations = &made["document"]["scenes"][0]["layers"][0]["animations"];
    let levels = &animations[0]["behavior"]["audio"]["levels"];
    let rate = levels["rate"].as_f64().expect("baked levels");
    let level = |t: f64| levels["values"][(t * rate) as usize].as_f64().unwrap();
    assert!(level(0.5) < 0.1 && level(1.5) > 0.9, "{levels}");
}

/// The app reads what waits and what is wrong, with a picture of the spot; an agent cannot say it
/// is the app.
#[tokio::test]
async fn attention_lists_warnings_with_a_picture_and_the_wire_cannot_be_the_person() {
    let (_dir, service) = temp_service();
    let doc = kino_schema::create_document();
    let created = service.store().create_project(doc, None).await.unwrap();
    let pid = created.document.id.clone();
    let text = json!({ "op": "add_layer", "layerType": "text", "name": "Words",
        "properties": { "text": "Lorem ipsum", "x": 200, "y": 200 } });
    let ops = json!({ "project": pid, "ops": [text] });
    let direct = kino_agent::CallerContext::for_channel("test");
    let added = service.call(kino_agent::ToolVerb::Edit, ops, direct).await;
    assert!(added.unwrap().ok);
    let held = service.dashboard_state().set_hold(true, "lunch").await;
    held.unwrap();
    let app = build_router(service.clone(), loopback_config(None));
    let get = async |uri: String| {
        let asked = Request::builder().uri(uri).body(Body::empty()).unwrap();
        app.clone().oneshot(asked).await.unwrap()
    };
    let now = read_json(get(format!("/api/dashboard/attention?project={pid}")).await).await;
    assert_eq!(now["waiting"][0]["kind"], "hold");
    let warnings = now["warnings"].as_array().unwrap();
    let found = warnings.iter().find(|w| w["rule"] == "placeholder_text");
    let found = found.unwrap_or_else(|| panic!("{now}"));
    assert_eq!(
        (&found["level"], &found["waitingFor"]),
        (&json!("broken"), &json!("agent"))
    );
    let id = found["id"].as_str().unwrap().replace(' ', "%20");
    let picture = get(format!(
        "/api/dashboard/attention/picture?project={pid}&id={id}"
    ))
    .await;
    assert_eq!(picture.status(), StatusCode::OK);
    assert_eq!(picture.headers()[header::CONTENT_TYPE], "image/jpeg");
    assert!(read_bytes(picture).await.starts_with(&[0xff, 0xd8]));
    let gone = get(format!(
        "/api/dashboard/attention/picture?project={pid}&id=x@y@0"
    ))
    .await;
    assert_eq!(gone.status(), StatusCode::NOT_FOUND);

    let sent = Request::builder()
        .method(Method::POST)
        .uri("/api/agent/notes")
        .header(header::CONTENT_TYPE, "application/json")
        .header("x-kino-channel", "desktop")
        .body(Body::from(json!({ "action": "unhold" }).to_string()))
        .unwrap();
    let refused = read_json(app.clone().oneshot(sent).await.unwrap()).await;
    assert!(refused.to_string().contains("yours"), "{refused}");
    assert!(service.dashboard_state().hold().on);
}
