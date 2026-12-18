//! Zero-migration compatibility tests for legacy Node workspaces in pure Rust.
//!
//! Uses a frozen legacy workspace captured directly from kino's Node backend
//! (`tests/fixtures/legacy-store/`: `store.json`, `project-history/`, `media/`,
//! `agent/`, and `operationReceipts` SHA-256 fingerprints):
//! 1. Copies the frozen legacy workspace into an isolated temp directory.
//! 2. Opens it with Rust `ProjectStore`, `AgentStateStore`, and `MediaLibrary`,
//!    verifying lossless loading of folders, projects, archived revisions, comments,
//!    easings, text effects, media records, agent state, and legacy `operationReceipts`.
//! 3. Mutates and saves from Rust, then verifies both fresh Rust reloads and exact
//!    on-disk JSON schema keys (camelCase fields, version, history files, agent state,
//!    and SHA-256 `operationReceipts` fingerprints matching the legacy Node format).

use std::fs;
use std::path::{Path, PathBuf};

use kino_schema::{LayerType, create_document, create_layer_with_id, create_scene_with_id};
use kino_store::{
    AccessRole, AgentStateStore, ApplyOperationsInput, CommentActor, MediaLibrary, NewCommentInput,
    ProjectStore, SaveEasingInput, UpdateProjectOptions, comment_key_hash,
    create_operation_request, current_turn,
};
use serde_json::{Value, json};
use uuid::Uuid;

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let dir = std::env::temp_dir().join(format!("{prefix}-{}", Uuid::new_v4()));
        fs::create_dir_all(&dir).expect("create temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn legacy_fixture_root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/legacy-store")
}

fn copy_dir_recursive(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create target dir");
    for entry in fs::read_dir(src).expect("read fixture dir") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name();
        if name == "fixture-manifest.json" {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(name);
        if src_path.is_dir() {
            copy_dir_recursive(&src_path, &dst_path);
        } else {
            fs::copy(&src_path, &dst_path).expect("copy fixture file");
        }
    }
}

fn load_manifest() -> Value {
    let path = legacy_fixture_root().join("fixture-manifest.json");
    let raw = fs::read_to_string(&path).expect("read fixture-manifest.json");
    serde_json::from_str(&raw).expect("parse fixture-manifest.json")
}

#[tokio::test]
async fn legacy_workspace_zero_migration_read_mutate_and_on_disk_schema_roundtrip() {
    let manifest = load_manifest();
    let folder_id = manifest["folderId"].as_str().expect("folderId");
    let comment_id = manifest["commentId"].as_str().expect("commentId");
    let easing_id = manifest["easingId"].as_str().expect("easingId");
    let text_effect_id = manifest["textEffectId"].as_str().expect("textEffectId");
    let media_id = manifest["mediaId"].as_str().expect("mediaId");
    let legacy_fp = manifest["legacyOpRequest"]["fingerprint"]
        .as_str()
        .expect("legacy fingerprint");

    let temp = TempDir::new("kino-legacy-store-roundtrip");
    copy_dir_recursive(&legacy_fixture_root(), &temp.0);

    // ---- Phase 1: Rust opens the frozen legacy workspace losslessly ----
    let store = ProjectStore::open(&temp.0).expect("rust openStore");

    let folders = store.list_folders().await.expect("list folders");
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].id, folder_id);
    assert_eq!(folders[0].name, "Campaigns");

    let proj = store
        .get_project("node-proj-1")
        .await
        .expect("get legacy project")
        .expect("legacy project exists");
    assert_eq!(proj.revision, 2);
    assert_eq!(proj.folder_id.as_deref(), Some(folder_id));
    assert_eq!(proj.document.name, "Launch Spot");
    assert_eq!(proj.document.scenes.len(), 1);
    assert_eq!(proj.document.scenes[0].layers.len(), 3);
    assert_eq!(
        proj.document.scenes[0].layers[0].src,
        format!("/api/media/{media_id}")
    );
    assert_eq!(proj.document.scenes[0].layers[2].text, "Hello Kino v2");
    assert_eq!(proj.comments.len(), 1);
    assert_eq!(proj.comments[0].id, comment_id);
    assert_eq!(proj.comments[0].text, "Check pacing at 1.5s");
    assert_eq!(proj.comments[0].time, Some(1.5));

    // Verify Rust reads the rev 1 snapshot written by legacy Node in `project-history/`.
    let rev1 = store
        .get_project_revision("node-proj-1", 1)
        .await
        .expect("get rev 1")
        .expect("rev 1 archived");
    assert_eq!(rev1.scenes[0].layers[2].text, "Hello Kino");

    // Verify Rust computes the exact same SHA-256 fingerprint as legacy Node and resolves
    // the saved legacy operationReceipt idempotently.
    let legacy_req = create_operation_request(
        Some("node-req-001"),
        "owner",
        1,
        &json!([{ "op": "update_text", "layer": "hero-title", "text": "Hello Kino v2" }]),
    )
    .expect("build legacy op request")
    .expect("Some(OperationRequest)");
    assert_eq!(legacy_req.fingerprint, legacy_fp);
    let legacy_receipt = store
        .get_operation_result("node-proj-1", &legacy_req)
        .await
        .expect("get_operation_result")
        .expect("legacy operationReceipt matched");
    assert_eq!(legacy_receipt.entry.revision, 2);
    assert_eq!(
        legacy_receipt.entry.document.scenes[0].layers[2].text,
        "Hello Kino v2"
    );

    let easings = store.list_easings().await.expect("list easings");
    assert_eq!(easings.len(), 1);
    assert_eq!(easings[0].id, easing_id);
    assert_eq!(easings[0].name, "Snappy Out");

    let effects = store.list_text_effects().await.expect("list text effects");
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0].id, text_effect_id);
    assert_eq!(effects[0].name, "Slide Up");

    // Verify MediaLibrary reads legacy Node's media file + `.json` sidecar record.
    let media_lib = MediaLibrary::open(temp.0.join("media")).expect("open legacy media library");
    let media_rec = media_lib
        .read_record(media_id)
        .expect("read legacy media record")
        .expect("media record exists");
    assert_eq!(media_rec.id, media_id);
    assert_eq!(media_rec.name.as_deref(), Some("hero.png"));
    assert_eq!(media_rec.mime.as_deref(), Some("image/png"));
    assert_eq!(media_rec.extra.get("width"), Some(&json!(1)));
    assert_eq!(media_rec.extra.get("height"), Some(&json!(1)));
    assert!(media_lib.media_path(media_id).is_file());

    // Verify AgentStateStore reads legacy Node's `agent/projects/node-proj-1.json` and recent decks.
    let agent_store = AgentStateStore::new(&temp.0);
    let legacy_state = agent_store
        .read("node-proj-1")
        .await
        .expect("read legacy agent state");
    assert_eq!(legacy_state.turns.len(), 1);
    assert_eq!(legacy_state.turns[0].calls, 2);
    assert_eq!(
        legacy_state.plan.steps,
        vec![json!("Intro title"), json!("CTA")]
    );
    assert!(legacy_state.deck.is_some());

    // ---- Phase 2: Mutate and save from Rust ----
    let mut updated_doc = proj.document.clone();
    updated_doc.scenes[0].layers[2].text = "Hello Kino v3 from Rust".to_string();
    let upd = store
        .update_project(
            "node-proj-1",
            updated_doc,
            proj.revision,
            UpdateProjectOptions::default(),
        )
        .await
        .expect("rust update legacy project");
    assert_eq!(upd.entry.revision, 3);

    let reply = store
        .add_comment(
            "node-proj-1",
            &NewCommentInput {
                text: "Adjusted in Rust".to_string(),
                author: Some("Rust Agent".to_string()),
                parent_id: Some(comment_id.to_string()),
                ..Default::default()
            },
            &CommentActor::local_owner(),
        )
        .await
        .expect("rust add reply comment");

    let rust_folder = store
        .create_folder("Rust Folder")
        .await
        .expect("rust create folder");

    let mut rust_doc = create_document();
    rust_doc.id = "rust-proj-1".to_string();
    rust_doc.name = "Rust Native Spot".to_string();
    let mut r_scene = create_scene_with_id("main-scene");
    r_scene.width = 1280.0;
    r_scene.height = 720.0;
    r_scene.duration = 6.0;
    let mut r_layer = create_layer_with_id(LayerType::Rectangle, "rust-box");
    r_layer.name = "Rust Box".to_string();
    r_scene.layers.push(r_layer);
    rust_doc.scenes = vec![r_scene];

    store
        .create_project(rust_doc, Some(&rust_folder.id))
        .await
        .expect("rust create project");

    let dup = store
        .duplicate_project("node-proj-1", None)
        .await
        .expect("rust duplicate project");
    assert_eq!(dup.document.name, "Launch Spot [copy]");

    let rust_easing = store
        .save_easing(SaveEasingInput {
            name: "Rust Ease".to_string(),
            easing: json!([0.25, 0.1, 0.25, 1.0]),
            intensity: Some(65),
        })
        .await
        .expect("rust save easing");
    assert!(!rust_easing.id.is_empty());

    agent_store
        .update("node-proj-1", |st| {
            current_turn(st, 1_700_000_005_000).calls += 1;
        })
        .await
        .expect("rust update agent state");

    // ---- Phase 3: Strict on-disk schema & fresh-reload verification ----
    let raw_store: Value = serde_json::from_str(
        &fs::read_to_string(temp.0.join("store.json")).expect("read on-disk store.json"),
    )
    .expect("parse on-disk store.json");
    assert_eq!(raw_store["version"], json!(1));
    assert_eq!(raw_store["folders"].as_array().unwrap().len(), 2);
    assert_eq!(raw_store["projects"].as_array().unwrap().len(), 3);
    assert_eq!(raw_store["easings"].as_array().unwrap().len(), 2);
    assert_eq!(raw_store["textEffects"].as_array().unwrap().len(), 1);

    let raw_node_proj = raw_store["projects"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["document"]["id"] == "node-proj-1")
        .expect("node-proj-1 in raw store.json");
    assert_eq!(raw_node_proj["revision"], json!(3));
    assert_eq!(raw_node_proj["folderId"], json!(folder_id));
    assert!(raw_node_proj["createdAt"].is_string());
    assert!(raw_node_proj["updatedAt"].is_string());
    assert!(raw_node_proj["trashedAt"].is_null());
    assert_eq!(raw_node_proj["historyRevisions"], json!([1, 2]));
    let history_id = raw_node_proj["historyId"]
        .as_str()
        .expect("camelCase historyId");
    let legacy_receipt_disk = raw_node_proj["operationReceipts"]
        .as_array()
        .expect("operationReceipts array")
        .iter()
        .find(|r| r["id"] == "node-req-001")
        .expect("node-req-001 receipt on disk");
    assert_eq!(legacy_receipt_disk["fingerprint"], json!(legacy_fp));
    assert_eq!(legacy_receipt_disk["scope"], json!("owner"));
    assert_eq!(legacy_receipt_disk["revision"], json!(2));
    assert_eq!(raw_node_proj["comments"][1]["parentId"], json!(comment_id));
    assert_eq!(raw_node_proj["comments"][1]["id"], json!(reply.id));
    assert_eq!(
        raw_node_proj["document"]["scenes"][0]["layers"][2]["fontSize"],
        json!(72.0)
    );

    // Verify on-disk project-history/<historyId>/{1,2}.json files exist with exact content.
    let hist_dir = temp.0.join("project-history").join(history_id);
    let rev1_disk: Value = serde_json::from_str(
        &fs::read_to_string(hist_dir.join("1.json")).expect("read rev 1 on disk"),
    )
    .expect("parse rev 1");
    let rev2_disk: Value = serde_json::from_str(
        &fs::read_to_string(hist_dir.join("2.json")).expect("read rev 2 on disk"),
    )
    .expect("parse rev 2");
    assert_eq!(rev1_disk["revision"], json!(1));
    assert_eq!(
        rev1_disk["document"]["scenes"][0]["layers"][2]["text"],
        "Hello Kino"
    );
    assert_eq!(rev2_disk["revision"], json!(2));
    assert_eq!(
        rev2_disk["document"]["scenes"][0]["layers"][2]["text"],
        "Hello Kino v2"
    );

    // Verify on-disk agent state preserves legacy fields and camelCase shape.
    let raw_agent: Value = serde_json::from_str(
        &fs::read_to_string(temp.0.join("agent/projects/node-proj-1.json"))
            .expect("read on-disk agent state"),
    )
    .expect("parse on-disk agent state");
    assert_eq!(raw_agent["plan"]["steps"], json!(["Intro title", "CTA"]));
    assert_eq!(raw_agent["turns"][0]["calls"], json!(3));

    // Re-open with a completely fresh ProjectStore instance to verify clean cold reload.
    let reloaded = ProjectStore::open(&temp.0).expect("cold reload ProjectStore");
    assert_eq!(reloaded.list_projects().await.unwrap().len(), 3);
    let reloaded_proj = reloaded
        .get_project("node-proj-1")
        .await
        .unwrap()
        .expect("reloaded node-proj-1");
    assert_eq!(reloaded_proj.revision, 3);
    assert_eq!(
        reloaded_proj.document.scenes[0].layers[2].text,
        "Hello Kino v3 from Rust"
    );
    assert_eq!(reloaded_proj.comments.len(), 2);
    assert_eq!(reloaded_proj.comments[1].id, reply.id);
    assert_eq!(
        reloaded
            .get_project_revision("node-proj-1", 1)
            .await
            .unwrap()
            .unwrap()
            .scenes[0]
            .layers[2]
            .text,
        "Hello Kino"
    );
    assert_eq!(
        reloaded
            .get_project_revision("node-proj-1", 2)
            .await
            .unwrap()
            .unwrap()
            .scenes[0]
            .layers[2]
            .text,
        "Hello Kino v2"
    );
}

#[tokio::test]
async fn rust_created_store_with_receipts_and_comments_matches_legacy_format() {
    let manifest = load_manifest();
    let expected_fp = manifest["rustReq42Expected"]["fingerprint"]
        .as_str()
        .expect("rustReq42Expected fingerprint");

    let temp = TempDir::new("kino-rust-legacy-format");
    let store = ProjectStore::open(&temp.0).expect("open store");

    let mut doc = create_document();
    doc.id = "fresh-rust".to_string();
    doc.name = "Created In Rust".to_string();
    let mut scene = create_scene_with_id("s1");
    scene.width = 1920.0;
    scene.height = 1080.0;
    scene.duration = 4.0;
    let mut layer = create_layer_with_id(LayerType::Text, "headline");
    layer.name = "Headline".to_string();
    layer.text = "Initial".to_string();
    scene.layers.push(layer);
    doc.scenes = vec![scene];

    store.create_project(doc, None).await.unwrap();

    let ops = json!([{ "op": "rename", "name": "Renamed Via Receipt" }]);
    let applied = store
        .apply_project_operations(
            "fresh-rust",
            ApplyOperationsInput {
                revision: 1,
                operations: ops.clone(),
                request_id: Some("rust-req-42".to_string()),
                scope: "owner".to_string(),
            },
            |d, _| {
                let mut next = d.clone();
                next.name = "Renamed Via Receipt".to_string();
                next.scenes[0].layers[0].text = "Updated".to_string();
                Ok(next)
            },
        )
        .await
        .unwrap();
    assert_eq!(applied.entry.revision, 2);

    // Verify Rust produces the exact same SHA-256 fingerprint as legacy Node's
    // `backend/operation-request.mjs` for this payload.
    let req = create_operation_request(Some("rust-req-42"), "owner", 1, &ops)
        .unwrap()
        .unwrap();
    assert_eq!(req.fingerprint, expected_fp);

    let key_hash = comment_key_hash(Some("abcdef0123456789abcdef0123456789"))
        .unwrap()
        .unwrap();
    store
        .add_comment(
            "fresh-rust",
            &NewCommentInput {
                text: "Looks crisp".to_string(),
                author: Some("Sean".to_string()),
                scene_id: Some("s1".to_string()),
                time: Some(1.0),
                ..Default::default()
            },
            &CommentActor::with_key_hash(AccessRole::Owner, Some(key_hash.clone())),
        )
        .await
        .unwrap();

    // Assert exact on-disk camelCase schema, SHA-256 receipt, authorKeyHash persistence, and rev 1 archive.
    let raw_store: Value = serde_json::from_str(
        &fs::read_to_string(temp.0.join("store.json")).expect("read raw store.json"),
    )
    .expect("parse raw store.json");
    assert_eq!(raw_store["version"], json!(1));
    let raw_proj = &raw_store["projects"][0];
    assert_eq!(raw_proj["revision"], json!(2));
    assert_eq!(raw_proj["document"]["name"], "Renamed Via Receipt");
    assert_eq!(
        raw_proj["document"]["scenes"][0]["layers"][0]["text"],
        "Updated"
    );
    let rust_receipt_disk = raw_proj["operationReceipts"]
        .as_array()
        .expect("operationReceipts array")
        .iter()
        .find(|r| r["id"] == "rust-req-42")
        .expect("rust-req-42 receipt on disk");
    assert_eq!(rust_receipt_disk["fingerprint"], json!(expected_fp));
    assert_eq!(rust_receipt_disk["scope"], json!("owner"));
    assert_eq!(rust_receipt_disk["revision"], json!(2));
    assert!(raw_proj["comments"][0]["authorId"].is_string());
    assert_eq!(raw_proj["comments"][0]["authorKeyHash"], json!(key_hash));

    let history_id = raw_proj["historyId"].as_str().expect("historyId");
    let rev1_disk: Value = serde_json::from_str(
        &fs::read_to_string(
            temp.0
                .join("project-history")
                .join(history_id)
                .join("1.json"),
        )
        .expect("read rev 1 archive"),
    )
    .expect("parse rev 1 archive");
    assert_eq!(rev1_disk["revision"], json!(1));
    assert_eq!(
        rev1_disk["document"]["scenes"][0]["layers"][0]["text"],
        "Initial"
    );

    // Fresh cold reload must strip authorKeyHash from public project view and match operationReceipt.
    let fresh = ProjectStore::open(&temp.0).expect("cold reload");
    let proj = fresh.get_project("fresh-rust").await.unwrap().unwrap();
    assert_eq!(proj.revision, 2);
    assert_eq!(proj.comments.len(), 1);
    assert_eq!(proj.comments[0].author, "Sean");
    assert!(
        proj.comments[0].author_key_hash.is_none(),
        "public get_project must strip authorKeyHash"
    );
    let receipt = fresh
        .get_operation_result("fresh-rust", &req)
        .await
        .unwrap()
        .expect("cold reload must match SHA-256 operationReceipt");
    assert_eq!(receipt.entry.revision, 2);
    assert_eq!(receipt.entry.document.name, "Renamed Via Receipt");
}
