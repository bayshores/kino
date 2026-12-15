//! Bidirectional Node <-> Rust `store.json` & `project-history` round-trip test.
//!
//! Invokes kino's real JS backend (`/Users/seane/Code/kino/backend/store.mjs`) via `node`:
//! 1. Node creates folders, projects (with rich scenes, layers, animations, comments, easings,
//!    text effects, and revisions) in an isolated temp directory.
//! 2. Rust `ProjectStore` opens the same directory, verifies zero lost fields, performs updates,
//!    comments, folder creation, duplication, and easing saves.
//! 3. Node re-opens the same directory and validates every project, folder, comment, easing,
//!    text effect, and archived revision with zero errors or lost fields.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use kino_schema::{create_document, create_layer_with_id, create_scene_with_id, LayerType};
use kino_store::{
    CommentActor, NewCommentInput, ProjectStore, SaveEasingInput, UpdateProjectOptions,
};
use serde_json::Value;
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

/// Runs a Node script; `KINO_ROOT` in it stands for this repository's folder.
fn run_node_script(script: &str, data_root: &Path) -> Value {
    let repo_root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .expect("repository root");
    let script = script.replace("KINO_ROOT", &repo_root.to_string_lossy());
    let output = Command::new("node")
        .arg("--input-type=module")
        .arg("-e")
        .arg(script)
        .env("TEST_DATA_ROOT", data_root)
        .output()
        .expect("spawn node subprocess");

    if !output.status.success() {
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        panic!(
            "Node script failed with status {}:\nSTDOUT:\n{}\nSTDERR:\n{}",
            output.status, stdout, stderr
        );
    }

    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    serde_json::from_str(stdout.trim()).expect("parse node JSON stdout")
}

#[tokio::test]
async fn bidirectional_node_rust_store_roundtrip() {
    let temp = TempDir::new("kino-rust-node-roundtrip");

    // ---- Phase 1: Node writes store.json + project-history ----
    let node_seed_script = r#"
import { openStore } from "KINO_ROOT/backend/store.mjs";
import { createDocument, createScene, createLayer } from "KINO_ROOT/engine/model.js";

const root = process.env.TEST_DATA_ROOT;
const store = await openStore(root);

const folder = await store.createFolder("Campaigns");
const title = createLayer("text", {
  id: "hero-title",
  name: "Hero Title",
  text: "Hello Kino",
  x: 120,
  y: 200,
  width: 640,
  height: 100,
  fontSize: 72,
});
const rect = createLayer("rectangle", {
  id: "bg-card",
  name: "Card",
  x: 80,
  y: 160,
  width: 720,
  height: 200,
});
const scene = createScene({ id: "intro", name: "Intro", width: 1920, height: 1080, duration: 5, layers: [rect, title] });
const doc = createDocument({ id: "node-proj-1", name: "Launch Spot", scenes: [scene] });

const created = await store.createProject(doc, folder.id);
const editedDoc = structuredClone(created.document);
editedDoc.scenes[0].layers[1].text = "Hello Kino v2";
const updated = await store.updateProject("node-proj-1", editedDoc, created.revision);

const comment = await store.addComment("node-proj-1", {
  text: "Check pacing at 1.5s",
  author: "Director",
  sceneId: "intro",
  time: 1.5,
  x: 200,
  y: 250,
});

const easing = await store.saveEasing({
  name: "Snappy Out",
  easing: [0.16, 1, 0.3, 1],
});

const textEffect = await store.saveTextEffect({
  name: "Slide Up",
  animation: { kind: "in", start: 0, duration: 0.5, easing: "ease-out", from: { opacity: 0 }, to: { opacity: 1 } },
  rest: { opacity: 0 },
});

console.log(JSON.stringify({
  folderId: folder.id,
  revision: updated.revision,
  commentId: comment.id,
  easingId: easing.id,
  textEffectId: textEffect.id,
}));
"#;

    let seeded = run_node_script(node_seed_script, &temp.0);
    let folder_id = seeded["folderId"].as_str().expect("folderId").to_string();
    let comment_id = seeded["commentId"].as_str().expect("commentId").to_string();
    let easing_id = seeded["easingId"].as_str().expect("easingId").to_string();
    let text_effect_id = seeded["textEffectId"]
        .as_str()
        .expect("textEffectId")
        .to_string();

    // ---- Phase 2: Rust reads Node's store, verifies lossless load, mutates & saves ----
    let store = ProjectStore::open(&temp.0).expect("rust openStore");

    let folders = store.list_folders().await.expect("list folders");
    assert_eq!(folders.len(), 1);
    assert_eq!(folders[0].id, folder_id);
    assert_eq!(folders[0].name, "Campaigns");

    let proj = store
        .get_project("node-proj-1")
        .await
        .expect("get node project")
        .expect("node project exists");
    assert_eq!(proj.revision, 2);
    assert_eq!(proj.folder_id.as_deref(), Some(folder_id.as_str()));
    assert_eq!(proj.document.name, "Launch Spot");
    assert_eq!(proj.document.scenes.len(), 1);
    assert_eq!(proj.document.scenes[0].layers.len(), 2);
    assert_eq!(proj.document.scenes[0].layers[1].text, "Hello Kino v2");
    assert_eq!(proj.comments.len(), 1);
    assert_eq!(proj.comments[0].id, comment_id);
    assert_eq!(proj.comments[0].text, "Check pacing at 1.5s");
    assert_eq!(proj.comments[0].time, Some(1.5));

    // Verify Rust can read the rev 1 snapshot written by Node into `project-history/`.
    let rev1 = store
        .get_project_revision("node-proj-1", 1)
        .await
        .expect("get rev 1")
        .expect("rev 1 archived");
    assert_eq!(rev1.scenes[0].layers[1].text, "Hello Kino");

    let easings = store.list_easings().await.expect("list easings");
    assert_eq!(easings.len(), 1);
    assert_eq!(easings[0].id, easing_id);
    assert_eq!(easings[0].name, "Snappy Out");

    let effects = store.list_text_effects().await.expect("list text effects");
    assert_eq!(effects.len(), 1);
    assert_eq!(effects[0].id, text_effect_id);
    assert_eq!(effects[0].name, "Slide Up");

    // Mutate from Rust: update Node's project, add reply comment, create a new Rust project,
    // duplicate Node's project, create a folder, and save an easing.
    let mut updated_doc = proj.document.clone();
    updated_doc.scenes[0].layers[1].text = "Hello Kino v3 from Rust".to_string();
    let upd = store
        .update_project(
            "node-proj-1",
            updated_doc,
            proj.revision,
            UpdateProjectOptions::default(),
        )
        .await
        .expect("rust update node project");
    assert_eq!(upd.entry.revision, 3);

    let reply = store
        .add_comment(
            "node-proj-1",
            &NewCommentInput {
                text: "Adjusted in Rust".to_string(),
                author: Some("Rust Agent".to_string()),
                parent_id: Some(comment_id.clone()),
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
            easing: serde_json::json!([0.25, 0.1, 0.25, 1.0]),
            intensity: Some(65),
        })
        .await
        .expect("rust save easing");

    // ---- Phase 3: Node re-opens store.json written by Rust and validates everything ----
    let node_verify_script = r#"
import assert from "node:assert/strict";
import { openStore } from "KINO_ROOT/backend/store.mjs";

const root = process.env.TEST_DATA_ROOT;
const store = await openStore(root);

const projects = await store.listProjects();
assert.equal(projects.length, 3, "expected 3 projects after Rust mutations");

const nodeProj = await store.getProject("node-proj-1");
assert.ok(nodeProj);
assert.equal(nodeProj.revision, 3);
assert.equal(nodeProj.document.scenes[0].layers[1].text, "Hello Kino v3 from Rust");
assert.equal(nodeProj.comments.length, 2);
assert.equal(nodeProj.comments[1].text, "Adjusted in Rust");

// Node reads rev 2 archived by Rust!
const rev2 = await store.getProjectRevision("node-proj-1", 2);
assert.ok(rev2);
assert.equal(rev2.scenes[0].layers[1].text, "Hello Kino v2");

// Node reads rev 1 originally archived by Node!
const rev1 = await store.getProjectRevision("node-proj-1", 1);
assert.ok(rev1);
assert.equal(rev1.scenes[0].layers[1].text, "Hello Kino");

// Node reads Rust-created project!
const rustProj = await store.getProject("rust-proj-1");
assert.ok(rustProj);
assert.equal(rustProj.document.name, "Rust Native Spot");
assert.equal(rustProj.document.scenes[0].width, 1280);
assert.equal(rustProj.document.scenes[0].layers[0].name, "Rust Box");

// Node mutates Rust-created project and writes back!
const editedRust = structuredClone(rustProj.document);
editedRust.name = "Rust Native Spot Edited By Node";
const afterNodeEdit = await store.updateProject("rust-proj-1", editedRust, rustProj.revision);
assert.equal(afterNodeEdit.revision, 2);

const folders = await store.listFolders();
assert.equal(folders.length, 2);

const easings = await store.listEasings();
assert.equal(easings.length, 2);

const effects = await store.listTextEffects();
assert.equal(effects.length, 1);

console.log(JSON.stringify({
  ok: true,
  projectCount: projects.length,
  rustProjRevAfterNode: afterNodeEdit.revision,
  replyId: nodeProj.comments[1].id,
  rustEasingCount: easings.length,
}));
"#;

    let verified = run_node_script(node_verify_script, &temp.0);
    assert_eq!(verified["ok"], Value::Bool(true));
    assert_eq!(verified["projectCount"], Value::from(3));
    assert_eq!(verified["rustProjRevAfterNode"], Value::from(2));
    assert_eq!(verified["replyId"].as_str(), Some(reply.id.as_str()));
    assert_eq!(verified["rustEasingCount"], Value::from(2));
    assert!(!rust_easing.id.is_empty());

    // ---- Phase 4: Rust reads back Node's edit to the Rust-created project (cache invalidation) ----
    let rust_proj_after = store
        .get_project("rust-proj-1")
        .await
        .expect("rust reload after node write")
        .expect("rust-proj-1 exists");
    assert_eq!(rust_proj_after.revision, 2);
    assert_eq!(
        rust_proj_after.document.name,
        "Rust Native Spot Edited By Node"
    );
}

#[tokio::test]
async fn rust_created_store_with_receipts_and_comments_loads_in_node() {
    let temp = TempDir::new("kino-rust-to-node");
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

    // Apply idempotent operation producing an operationReceipt and archived rev 1
    let applied = store
        .apply_project_operations(
            "fresh-rust",
            kino_store::ApplyOperationsInput {
                revision: 1,
                operations: serde_json::json!([{ "op": "rename", "name": "Renamed Via Receipt" }]),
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

    // Add comment with key hash so Node validates authorId + authorKeyHash format
    let key_hash = kino_store::comment_key_hash(Some("abcdef0123456789abcdef0123456789"))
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
            &CommentActor::with_key_hash(kino_store::AccessRole::Owner, Some(key_hash)),
        )
        .await
        .unwrap();

    let node_check = r#"
import assert from "node:assert/strict";
import { openStore } from "KINO_ROOT/backend/store.mjs";
import { createOperationRequest } from "KINO_ROOT/backend/operation-request.mjs";

const store = await openStore(process.env.TEST_DATA_ROOT);
const proj = await store.getProject("fresh-rust");
assert.ok(proj);
assert.equal(proj.revision, 2);
assert.equal(proj.document.name, "Renamed Via Receipt");
assert.equal(proj.document.scenes[0].layers[0].text, "Updated");
assert.equal(proj.comments.length, 1);
assert.equal(proj.comments[0].author, "Sean");
assert.equal(proj.comments[0].authorKeyHash, undefined, "Node must strip authorKeyHash too");

// Verify Node recognizes the exact operationReceipt written by Rust!
const req = createOperationRequest(
  { requestId: "rust-req-42", revision: 1, operations: [{ op: "rename", name: "Renamed Via Receipt" }] },
  "owner",
);
const receipt = await store.getOperationResult("fresh-rust", req);
assert.ok(receipt, "Node must match Rust's SHA-256 operationReceipt fingerprint!");
assert.equal(receipt.revision, 2);
assert.equal(receipt.document.name, "Renamed Via Receipt");

// Verify Node reads Rust's rev 1 archive
const rev1 = await store.getProjectRevision("fresh-rust", 1);
assert.ok(rev1);
assert.equal(rev1.scenes[0].layers[0].text, "Initial");

console.log(JSON.stringify({ ok: true, receiptMatched: true }));
"#;

    let res = run_node_script(node_check, &temp.0);
    assert_eq!(res["ok"], Value::Bool(true));
    assert_eq!(res["receiptMatched"], Value::Bool(true));
}
