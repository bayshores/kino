use std::fs;
use std::io::Write as _;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use axum::body::Body;
use axum::http::{Method, Request, StatusCode, header};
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

use crate::auth::{HEADER_OWNER, HEADER_SHARE, constant_time_eq, sanitize_json_secrets};
use crate::runtime::{generate_owner_token, read_runtime_record, runtime_file_path};
use crate::stage_themes::StageThemeManager;
use crate::ws::PRESENCE_COLORS;
use crate::{ServerConfig, ServerOptions, build_router_with_state, spawn_server};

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

fn build_router(service: Arc<AgentService>, config: ServerConfig) -> axum::Router {
    build_router_with_state(service, config, ServerOptions::default()).0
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
// 1. Auth, Origin Guard, Secret Redaction
// ============================================================================

#[tokio::test]
async fn auth_rejects_missing_or_wrong_owner_token_and_accepts_valid_token() {
    let (_dir, service) = temp_service();
    let owner_token = generate_owner_token();
    let app = build_router(service, loopback_config(Some(&owner_token)));

    // Missing token -> 403
    let resp = app
        .clone()
        .oneshot(
            Request::builder()
                .uri("/api/dashboard/snapshot")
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
                .uri("/api/dashboard/snapshot")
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
                .uri("/api/dashboard/snapshot")
                .header(HEADER_OWNER, &owner_token)
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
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
                .uri("/api/access")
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
                .uri("/api/access")
                .header(header::HOST, "example.com:4317")
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(bad_host.status(), StatusCode::FORBIDDEN);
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
// 3. REST API: Projects, History, Ops, Agent Bridge, Media Range
// ============================================================================

#[tokio::test]
async fn projects_ops_history_and_agent_bridge() {
    let (_dir, service) = temp_service();
    let app = build_router(service.clone(), loopback_config(None));

    // Health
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

    // No header makes an agent's call the person's: the approval rules are changed in the app.
    let rules = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/agent/project")
                .header(header::CONTENT_TYPE, "application/json")
                .header("x-kino-channel", "desktop")
                .body(Body::from(
                    json!({ "action": "settings", "settings": { "approvalMode": "auto" } })
                        .to_string(),
                ))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(rules.status(), StatusCode::OK);
    assert_eq!(read_json(rules).await["errorCode"], "person_only");
    assert_eq!(
        service.dashboard_state().settings().approval_mode,
        kino_schema::ApprovalMode::Ask
    );

    let doc = make_doc("Launch Cut");
    let project_id = doc.id.clone();
    service.store().create_project(doc, None).await.unwrap();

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

    // `kino watch` reads the snapshot: the record, and a note as soon as it is left
    let note = json!({ "project": project_id, "action": "add", "text": "slower at the end" });
    let noted = app
        .clone()
        .oneshot(
            Request::builder()
                .method(Method::POST)
                .uri("/api/agent/notes")
                .header(header::CONTENT_TYPE, "application/json")
                .body(Body::from(note.to_string()))
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(read_json(noted).await["ok"], true);
    let snapshot = app
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("/api/dashboard/snapshot?project={project_id}"))
                .body(Body::empty())
                .unwrap(),
        )
        .await
        .unwrap();
    assert_eq!(snapshot.status(), StatusCode::OK);
    let snapshot = read_json(snapshot).await;
    assert_eq!(snapshot["projectId"], project_id);
    assert_eq!(snapshot["record"]["revision"], 2);
    assert_eq!(snapshot["agent"]["notes"][0]["text"], "slower at the end");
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
    let app = build_router(service.clone(), loopback_config(Some(&owner_token)));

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
    service
        .shares()
        .revoke(&project_id, &comment_share.grant.id)
        .await
        .unwrap();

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

#[tokio::test]
async fn an_edit_link_changes_only_its_own_project_and_a_view_link_nothing() {
    let (_dir, service) = temp_service();
    let (doc, other) = (make_doc("Shared Cut"), make_doc("Private Cut"));
    let (shared, private) = (doc.id.clone(), other.id.clone());
    for doc in [doc, other] {
        service.store().create_project(doc, None).await.unwrap();
    }
    let shares = service.shares();
    let edit = shares.create(&shared, AccessRole::Edit, "").await.unwrap();
    let view = shares.create(&shared, AccessRole::View, "").await.unwrap();
    let app = build_router(service, loopback_config(Some(&generate_owner_token())));
    let send = |method: Method, uri: String, token: &str, body: Value| {
        let request = Request::builder()
            .method(method)
            .uri(uri)
            .header(HEADER_SHARE, token)
            .header(header::CONTENT_TYPE, "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let app = app.clone();
        async move {
            let answer = app.oneshot(request).await.unwrap();
            (answer.status(), read_json(answer).await)
        }
    };

    let open = "/api/shared-project".to_string();
    let (status, opened) = send(Method::GET, open, &edit.token, json!({})).await;
    assert_eq!(
        (status, &opened["access"]["role"]),
        (StatusCode::OK, &json!("edit"))
    );
    let mut document = opened["document"].clone();
    document["name"] = json!("Client Cut");
    let save = json!({ "document": document, "revision": 1 });
    let rename = json!({ "operations": [{ "type": "rename_project", "name": "Client Cut 2" }] });
    for (token, id, status) in [
        (&view.token, &shared, StatusCode::FORBIDDEN),
        (&edit.token, &private, StatusCode::FORBIDDEN),
        (&edit.token, &shared, StatusCode::OK),
    ] {
        let uri = format!("/api/projects/{id}");
        let (put, _) = send(Method::PUT, uri.clone(), token, save.clone()).await;
        let (ops, _) = send(Method::POST, format!("{uri}/ops"), token, rename.clone()).await;
        assert_eq!((put, ops), (status, status), "{uri}");
    }
}

// ============================================================================
// 5. Background Packs: Zip Install Guards
// ============================================================================

#[tokio::test]
async fn a_background_pack_installs_and_an_unsafe_one_is_refused() {
    let dir = TempDir::new().unwrap();
    let manager = StageThemeManager::default();
    let safe_svg = "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 10 10\"></svg>";
    let scripted_svg = "<svg><script>alert(1)</script></svg>";
    let pack = |id: &str, svg: &str, extra: Option<&str>, link: bool| {
        let mut zip = zip::ZipWriter::new(std::io::Cursor::new(Vec::new()));
        let opts = SimpleFileOptions::default();
        let manifest = sample_stage_manifest(id, "Studio Mist").to_string();
        let mut files = vec![
            ("manifest.json", manifest.as_str()),
            ("poster.webp", "RIFF0000WEBPdata1234"),
            ("hero.svg", svg),
        ];
        files.extend(extra.map(|name| (name, "x")));
        for (name, body) in files {
            zip.start_file(format!("{id}/{name}"), opts).unwrap();
            zip.write_all(body.as_bytes()).unwrap();
        }
        if link {
            let name = format!("{id}/link.webp");
            zip.add_symlink(name, "/etc/passwd", opts).unwrap();
        }
        zip.finish().unwrap().into_inner()
    };
    let install = async |zip: Vec<u8>, id: &str| {
        manager
            .install_from_zip_bytes(dir.path(), None, &zip, id, json!({ "kind": "test" }), None)
            .await
    };

    let made = install(pack("studio-mist", safe_svg, None, false), "studio-mist")
        .await
        .unwrap();
    assert_eq!(made.id, "studio-mist");
    let installed = dir.path().join("stage-themes/studio-mist");
    assert!(installed.join("poster.webp").exists() && installed.join(".source.json").exists());

    for (zip, id, reason) in [
        (pack("bad", scripted_svg, None, false), "bad", "scripts"),
        (pack("bad", safe_svg, None, true), "bad", "symlinks"),
        (
            pack("bad", safe_svg, Some("../../x"), false),
            "bad",
            "traversal",
        ),
        (pack("bad", safe_svg, None, false), "other", "requested id"),
        (
            pack("rain-glass", safe_svg, None, false),
            "rain-glass",
            "built-in",
        ),
    ] {
        let refused = install(zip, id).await.unwrap_err();
        assert_eq!(refused.status, StatusCode::BAD_REQUEST);
        assert!(
            refused.message.contains(reason),
            "{reason}: {}",
            refused.message
        );
    }
    assert_eq!(
        fs::read_dir(dir.path().join("stage-themes"))
            .unwrap()
            .count(),
        1
    );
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

/// The app and the agent revoke and trash through the store, not through this server.
#[tokio::test]
async fn revoking_a_link_or_trashing_its_project_closes_the_open_viewer() {
    let (_dir, service) = temp_service();
    let options = ServerOptions {
        write_runtime_json: false,
        ..ServerOptions::default()
    };
    let running = spawn_server(Arc::clone(&service), loopback_config(None), options)
        .await
        .unwrap();
    for revoke in [true, false] {
        let doc = make_doc("Shared Film");
        let project_id = doc.id.clone();
        service.store().create_project(doc, None).await.unwrap();
        let share = service
            .shares()
            .create(&project_id, AccessRole::View, "")
            .await
            .unwrap();
        let url = format!("ws://{}/collaboration?share={}", running.addr, share.token);
        let (mut ws, _) = tokio_tungstenite::connect_async(url).await.unwrap();
        let join = json!({ "type": "join", "projectId": project_id }).to_string();
        ws.send(TungMessage::Text(join.into())).await.unwrap();
        assert_eq!(ws_next_json(&mut ws).await["type"], "presence");
        assert_eq!(ws_next_json(&mut ws).await["type"], "comments");

        if revoke {
            let id = &share.grant.id;
            service.shares().revoke(&project_id, id).await.unwrap();
        } else {
            service.store().trash_project(&project_id).await.unwrap();
        }
        let closed = tokio::time::timeout(Duration::from_secs(3), ws.next()).await;
        assert!(
            matches!(closed, Ok(Some(Ok(TungMessage::Close(_))))),
            "revoke {revoke}: {closed:?}"
        );
    }
    running.shutdown().await.unwrap();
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
