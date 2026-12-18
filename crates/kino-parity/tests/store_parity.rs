//! End-to-end frozen-fixture parity tests for `kino-store` + `kino-ops`:
//! legacy workspace load/mutate/ops/receipts/on-disk schema round-trip,
//! 3-way stale merge parity against the frozen canonical output,
//! and O(1) perf-budget verification against `crates/kino-store/tests/fixtures/perf-budget.json`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use kino_ops::{OperationContext, apply_operations};
use kino_parity::{assert_json_approx_eq, read_fixture_json, repo_root};
use kino_schema::{LayerType, create_document, create_layer_with_id, create_scene_with_id};
use kino_store::tokio::runtime::Runtime;
use kino_store::{
    AgentStateStore, ApplyOperationsInput, CommentActor, NewCommentInput, PerfSnapshot,
    ProjectStore, SaveEasingInput, StoreError, UpdateProjectOptions, current_turn,
    global_perf_counters,
};
use serde_json::{Value, json};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
static PERF_COUNTER_GUARD: Mutex<()> = Mutex::new(());

struct TempDir(PathBuf);

impl TempDir {
    fn new(prefix: &str) -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("system clock")
            .as_nanos();
        let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("{prefix}-{}-{nanos}-{seq}", std::process::id()));
        fs::create_dir_all(&dir).expect("create isolated temp dir");
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn build_rt() -> Runtime {
    kino_store::tokio::runtime::Builder::new_multi_thread()
        .worker_threads(2)
        .enable_all()
        .build()
        .expect("build tokio runtime")
}

fn copy_legacy_fixture(src: &Path, dst: &Path) {
    fs::create_dir_all(dst).expect("create target dir");
    for entry in fs::read_dir(src).expect("read legacy fixture dir") {
        let entry = entry.expect("dir entry");
        let name = entry.file_name();
        if name == "fixture-manifest.json" {
            continue;
        }
        let src_path = entry.path();
        let dst_path = dst.join(name);
        if src_path.is_dir() {
            copy_legacy_fixture(&src_path, &dst_path);
        } else {
            fs::copy(&src_path, &dst_path).expect("copy legacy fixture file");
        }
    }
}

#[test]
fn store_legacy_rust_roundtrip_with_ops_and_receipts() {
    let _guard = PERF_COUNTER_GUARD.lock().unwrap_or_else(|e| e.into_inner());
    let rt = build_rt();
    let temp = TempDir::new("kino-parity-store-roundtrip");

    let legacy_root = repo_root().join("crates/kino-store/tests/fixtures/legacy-store");
    let manifest: Value = serde_json::from_str(
        &fs::read_to_string(legacy_root.join("fixture-manifest.json"))
            .expect("read legacy fixture-manifest.json"),
    )
    .expect("parse fixture-manifest.json");
    copy_legacy_fixture(&legacy_root, &temp.0);

    let folder_id = manifest["folderId"].as_str().expect("folderId").to_string();
    let comment_id = manifest["commentId"]
        .as_str()
        .expect("commentId")
        .to_string();
    let easing_id = manifest["easingId"].as_str().expect("easingId").to_string();
    let text_effect_id = manifest["textEffectId"]
        .as_str()
        .expect("textEffectId")
        .to_string();

    // Step 1: Rust opens the frozen legacy workspace, verifies lossless load, applies kino_ops
    // transactions + idempotent operation receipts, adds a comment/easing, and duplicates.
    let (rust_doc_after_ops, rust_comment_id, rust_dup_id, rust_easing_id) = rt.block_on(async {
        let store = ProjectStore::open(&temp.0).expect("rust openStore");

        let folders = store.list_folders().await.expect("list folders");
        assert_eq!(folders.len(), 1);
        assert_eq!(folders[0].id, folder_id);
        assert_eq!(folders[0].name, "Campaigns");

        let proj = store
            .get_project("node-proj-1")
            .await
            .expect("get project")
            .expect("project exists");
        assert_eq!(proj.revision, 2);
        assert_eq!(proj.folder_id.as_deref(), Some(folder_id.as_str()));
        assert_eq!(proj.document.scenes[0].layers[2].text, "Hello Kino v2");

        let rev1 = store
            .get_project_revision("node-proj-1", 1)
            .await
            .expect("get rev1")
            .expect("rev1 archived");
        assert_eq!(rev1.scenes[0].layers[2].text, "Hello Kino");

        let ops_payload = json!([
            {
                "type": "add_layer",
                "sceneId": "intro",
                "layerType": "ellipse",
                "properties": {
                    "id": "rust-dot",
                    "name": "Rust Badge",
                    "x": 900,
                    "y": 140,
                    "width": 64,
                    "height": 64,
                    "fill": "#33cc99"
                }
            },
            {
                "type": "update_layer",
                "sceneId": "intro",
                "layerId": "bg-card",
                "properties": { "x": 100 }
            }
        ]);

        let apply_closure = |doc: &kino_schema::Document,
                             ops: &Value|
         -> Result<kino_schema::Document, StoreError> {
            let slice = ops
                .as_array()
                .ok_or_else(|| StoreError::invalid_request("operations must be array"))?;
            let res = apply_operations(doc, slice, &OperationContext::default())
                .map_err(|err| StoreError::invalid_request(err.to_string()))?;
            Ok(res.document)
        };

        let first_apply = store
            .apply_project_operations(
                "node-proj-1",
                ApplyOperationsInput {
                    revision: 2,
                    operations: ops_payload.clone(),
                    request_id: Some("req-parity-001".to_string()),
                    scope: "owner".to_string(),
                },
                apply_closure,
            )
            .await
            .expect("first apply_project_operations");
        assert_eq!(first_apply.entry.revision, 3);
        assert_eq!(first_apply.entry.document.scenes[0].layers.len(), 4);

        // Replaying the same requestId + payload must be idempotent (stays at rev 3).
        let replay_apply = store
            .apply_project_operations(
                "node-proj-1",
                ApplyOperationsInput {
                    revision: 2,
                    operations: ops_payload,
                    request_id: Some("req-parity-001".to_string()),
                    scope: "owner".to_string(),
                },
                apply_closure,
            )
            .await
            .expect("idempotent replay");
        assert_eq!(replay_apply.entry.revision, 3);

        let rust_comment = store
            .add_comment(
                "node-proj-1",
                &NewCommentInput {
                    text: "Rust added badge cleanly".to_string(),
                    author: Some("Verifier".to_string()),
                    scene_id: Some("intro".to_string()),
                    time: Some(2.0),
                    x: Some(900.0),
                    y: Some(140.0),
                    ..Default::default()
                },
                &CommentActor::local_owner(),
            )
            .await
            .expect("rust add_comment");

        let rust_easing = store
            .save_easing(SaveEasingInput {
                name: "Rust Spring".to_string(),
                easing: json!([0.2, 0.9, 0.3, 1.0]),
                intensity: None,
            })
            .await
            .expect("rust save_easing");

        let dup = store
            .duplicate_project("node-proj-1", None)
            .await
            .expect("rust duplicate_project");

        (
            serde_json::to_value(&first_apply.entry.document).expect("serialize rust doc"),
            rust_comment.id,
            dup.document.id,
            rust_easing.id,
        )
    });

    // Step 2: Cold reload from disk and verify zero lost fields + exact on-disk camelCase schema.
    let raw_store: Value = serde_json::from_str(
        &fs::read_to_string(temp.0.join("store.json")).expect("read store.json"),
    )
    .expect("parse store.json");
    assert_eq!(raw_store["version"], json!(1));
    assert_eq!(raw_store["folders"].as_array().unwrap().len(), 1);
    assert_eq!(raw_store["projects"].as_array().unwrap().len(), 2);

    rt.block_on(async {
        let reopened = ProjectStore::open(&temp.0).expect("cold reopen store");
        let folders = reopened.list_folders().await.expect("list folders");
        let projects = reopened.list_projects().await.expect("list projects");
        let proj = reopened
            .get_project("node-proj-1")
            .await
            .expect("get project")
            .expect("node-proj-1 exists");
        let rev1 = reopened
            .get_project_revision("node-proj-1", 1)
            .await
            .expect("rev1")
            .expect("rev1 exists");
        let rev2 = reopened
            .get_project_revision("node-proj-1", 2)
            .await
            .expect("rev2")
            .expect("rev2 exists");
        let easings = reopened.list_easings().await.expect("easings");
        let text_effects = reopened.list_text_effects().await.expect("text effects");

        assert_eq!(folders.len(), 1);
        assert_eq!(proj.revision, 3);
        assert_eq!(rev1.scenes[0].layers[2].text, "Hello Kino");
        assert_eq!(rev2.scenes[0].layers[2].text, "Hello Kino v2");

        let mut actual_ids: Vec<String> = projects.into_iter().map(|p| p.id).collect();
        actual_ids.sort();
        let mut expected_ids = vec!["node-proj-1".to_string(), rust_dup_id];
        expected_ids.sort();
        assert_eq!(actual_ids, expected_ids);

        let comment_ids: Vec<&str> = proj.comments.iter().map(|c| c.id.as_str()).collect();
        assert!(comment_ids.contains(&comment_id.as_str()));
        assert!(comment_ids.contains(&rust_comment_id.as_str()));

        let easing_ids: Vec<&str> = easings.iter().map(|e| e.id.as_str()).collect();
        assert!(easing_ids.contains(&easing_id.as_str()));
        assert!(easing_ids.contains(&rust_easing_id.as_str()));

        let text_effect_ids: Vec<&str> = text_effects.iter().map(|t| t.id.as_str()).collect();
        assert!(text_effect_ids.contains(&text_effect_id.as_str()));

        let reloaded_doc = serde_json::to_value(&proj.document).expect("serialize reloaded doc");
        assert_json_approx_eq(&reloaded_doc, &rust_doc_after_ops, 1e-6, "roundtrip_doc")
            .expect("cold reload of Rust-updated document must match 100%");
    });
}

#[test]
fn store_three_way_merge_parity_with_frozen_fixture() {
    let _guard = PERF_COUNTER_GUARD.lock().unwrap_or_else(|e| e.into_inner());
    let rt = build_rt();
    let rust_temp = TempDir::new("kino-parity-merge-rust");

    let fixture = read_fixture_json("store_parity.json");
    let expected_res = &fixture["three_way_merge"];

    let rust_res = rt.block_on(async {
        let store = ProjectStore::open(&rust_temp.0).expect("open rust store");

        let base = kino_schema::parse_document_value(json!({
            "version": 6,
            "id": "merge-proj",
            "name": "Base Spot",
            "scenes": [{
                "id": "s1",
                "name": "Scene 1",
                "width": 1920,
                "height": 1080,
                "duration": 5.0,
                "layers": [
                    { "id": "card", "type": "rectangle", "name": "Card", "x": 100, "y": 120, "width": 300, "height": 180 },
                    { "id": "title", "type": "text", "name": "Title", "text": "Original", "x": 100, "y": 360, "width": 500, "height": 80 }
                ]
            }]
        }))
        .expect("parse base");

        let created = store.create_project(base, None).await.expect("create");

        let mut ours = created.document.clone();
        ours.name = "Ours Spot".to_string();
        ours.scenes[0].layers[0].x = 240.0;
        ours.scenes[0].layers[1].text = "Ours Title".to_string();
        store
            .update_project("merge-proj", ours, 1, UpdateProjectOptions::default())
            .await
            .expect("ours update");

        let mut theirs = created.document.clone();
        theirs.scenes[0].layers[0].y = 300.0;
        theirs.scenes[0].layers[1].text = "Theirs Title".to_string();
        let merged = store
            .update_project("merge-proj", theirs, 1, UpdateProjectOptions::with_ops_merge())
            .await
            .expect("theirs 3-way merge");

        json!({
            "revision": merged.entry.revision,
            "merged": merged.merged,
            "document": serde_json::to_value(&merged.entry.document).expect("serialize doc"),
            "conflicts": merged.conflicts,
        })
    });

    assert_json_approx_eq(expected_res, &rust_res, 1e-6, "store_3way_merge")
        .expect("store 3-way merge parity against frozen fixture");
}

#[test]
fn store_perf_budget_parity_against_kino_json() {
    let _guard = PERF_COUNTER_GUARD.lock().unwrap_or_else(|e| e.into_inner());
    let rt = build_rt();
    let budget_path = repo_root().join("crates/kino-store/tests/fixtures/perf-budget.json");
    let raw = fs::read_to_string(&budget_path)
        .expect("read crates/kino-store/tests/fixtures/perf-budget.json");
    let budget: Value = serde_json::from_str(&raw).expect("parse perf-budget.json");
    let calls_budget = budget["calls"].as_object().expect("budget.calls object");

    let measure = |project_count: usize| -> BTreeMap<String, PerfSnapshot> {
        rt.block_on(async {
            let temp = TempDir::new("kino-parity-perf-budget");
            let store = ProjectStore::open(&temp.0).expect("open store");
            let agent_state = AgentStateStore::new(&temp.0);

            for i in 0..project_count {
                let mut doc = create_document();
                doc.id = format!("p{i}");
                doc.name = format!("p{i}");
                let mut scene = create_scene_with_id("s1");
                scene.duration = 4.0;
                let mut rect = create_layer_with_id(LayerType::Rectangle, "box");
                rect.name = "box".to_string();
                rect.x = 100.0;
                rect.y = 200.0;
                rect.width = 200.0;
                rect.height = 200.0;
                scene.layers = vec![rect];
                doc.scenes = vec![scene];
                store.create_project(doc, None).await.expect("create");
            }

            // Warmup to establish cached store + agent state.
            let _ = store.get_project("p0").await.expect("warmup get");
            agent_state
                .update("p0", |st| {
                    let turn = current_turn(st, 1_700_000_000_000);
                    turn.calls += 1;
                })
                .await
                .expect("warmup state");

            let counters = global_perf_counters();
            let mut out = BTreeMap::new();

            // status
            let before = counters.snapshot();
            let _ = store.get_project("p0").await.expect("status get");
            let _ = store.list_projects().await.expect("status list");
            agent_state.update("p0", |_| {}).await.expect("noop state");
            agent_state
                .update("p0", |st| {
                    current_turn(st, 1_700_000_001_000).calls += 1;
                })
                .await
                .expect("status state");
            out.insert("status".to_string(), counters.snapshot().delta(&before));

            // inspect
            let before = counters.snapshot();
            let _ = store.get_project_readonly("p0").await.expect("inspect get");
            agent_state
                .update("p0", |st| {
                    current_turn(st, 1_700_000_002_000).calls += 1;
                })
                .await
                .expect("inspect state");
            out.insert("inspect".to_string(), counters.snapshot().delta(&before));

            // edit (via real kino_ops::apply_operations)
            let before = counters.snapshot();
            let p0 = store
                .get_project("p0")
                .await
                .expect("edit get")
                .expect("p0");
            let ops = vec![json!({
                "type": "update_layer",
                "sceneId": "s1",
                "layerId": "box",
                "properties": { "x": 180.0 }
            })];
            let applied = apply_operations(&p0.document, &ops, &OperationContext::default())
                .expect("apply edit op");
            store
                .update_project(
                    "p0",
                    applied.document,
                    p0.revision,
                    UpdateProjectOptions::default(),
                )
                .await
                .expect("edit update");
            agent_state
                .update("p0", |st| {
                    current_turn(st, 1_700_000_003_000).calls += 1;
                })
                .await
                .expect("edit state");
            out.insert("edit".to_string(), counters.snapshot().delta(&before));

            out
        })
    };

    let costs_1 = measure(1);
    let costs_20 = measure(20);

    for call in ["status", "inspect", "edit"] {
        let c1 = &costs_1[call];
        let c20 = &costs_20[call];
        assert_eq!(
            (
                c1.store_parses,
                c1.store_writes,
                c1.store_document_texts,
                c1.state_writes,
                c1.font_registries_built
            ),
            (
                c20.store_parses,
                c20.store_writes,
                c20.store_document_texts,
                c20.state_writes,
                c20.font_registries_built
            ),
            "O(1) store invariant violated for `{call}`: 1-project={c1:?} vs 20-project={c20:?}"
        );

        let b = calls_budget
            .get(call)
            .unwrap_or_else(|| panic!("missing `{call}` in perf-budget.json"));
        assert!(
            c20.store_parses <= b["storeParses"].as_u64().unwrap(),
            "{call}: storeParses {} > budget {}",
            c20.store_parses,
            b["storeParses"]
        );
        assert!(
            c20.store_writes <= b["storeWrites"].as_u64().unwrap(),
            "{call}: storeWrites {} > budget {}",
            c20.store_writes,
            b["storeWrites"]
        );
        assert!(
            c20.store_document_texts <= b["storeDocumentTexts"].as_u64().unwrap(),
            "{call}: storeDocumentTexts {} > budget {}",
            c20.store_document_texts,
            b["storeDocumentTexts"]
        );
        assert!(
            c20.state_writes <= b["stateWrites"].as_u64().unwrap(),
            "{call}: stateWrites {} > budget {}",
            c20.state_writes,
            b["stateWrites"]
        );
        assert!(
            c20.font_registries_built <= b["fontRegistriesBuilt"].as_u64().unwrap(),
            "{call}: fontRegistriesBuilt {} > budget {}",
            c20.font_registries_built,
            b["fontRegistriesBuilt"]
        );
    }
}
