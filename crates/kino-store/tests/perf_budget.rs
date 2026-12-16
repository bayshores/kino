//! Exact port of `backend/perf-budget.test.mjs`: proves that 1-project vs 20-project
//! store and agent-state operations have identical O(1) cost and stay strictly within
//! `/Users/seane/Code/kino/tests/perf-budget.json`.

use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

use kino_schema::{LayerType, create_document, create_layer_with_id, create_scene_with_id};
use kino_store::{
    AgentStateStore, PerfSnapshot, ProjectStore, UpdateProjectOptions, current_turn,
    global_perf_counters,
};
use serde::Deserialize;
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

#[derive(Debug, Deserialize)]
struct BudgetFile {
    calls: BTreeMap<String, CallBudget>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CallBudget {
    store_parses: u64,
    store_writes: u64,
    store_document_texts: u64,
    state_writes: u64,
    font_registries_built: u64,
}

async fn run_call_costs(project_count: usize) -> BTreeMap<String, PerfSnapshot> {
    let temp = TempDir::new("kino-rust-perf-budget");
    let store = ProjectStore::open(&temp.0).expect("open store");
    let agent_state = AgentStateStore::new(&temp.0);

    for i in 0..project_count {
        let mut doc = create_document();
        doc.id = format!("p{i}");
        doc.name = format!("p{i}");
        let mut scene = create_scene_with_id("s1");
        scene.duration = 4.0;
        let mut title = create_layer_with_id(LayerType::Text, "title");
        title.name = "title".to_string();
        title.text = "kino".to_string();
        title.x = 100.0;
        title.y = 100.0;
        title.width = 600.0;
        title.height = 120.0;
        title.font_size = 96.0;
        let mut rect = create_layer_with_id(LayerType::Rectangle, "box");
        rect.name = "box".to_string();
        rect.x = 100.0;
        rect.y = 400.0;
        rect.width = 200.0;
        rect.height = 200.0;
        scene.layers = vec![title, rect];
        doc.scenes = vec![scene];
        store
            .create_project(doc, None)
            .await
            .expect("create project");
    }

    // Warmup calls: establish initial cached state and first agent state file, matching JS test.
    let _ = store.get_project("p0").await.expect("warmup status");
    agent_state
        .update("p0", |st| {
            st.codes.by_id.insert("s1".to_string(), "s1".to_string());
            st.codes.by_id.insert("title".to_string(), "L1".to_string());
            st.codes.by_id.insert("box".to_string(), "L2".to_string());
            let turn = current_turn(st, 1_700_000_000_000);
            turn.calls += 1;
        })
        .await
        .expect("warmup agent state");

    let mut p0 = store
        .get_project("p0")
        .await
        .expect("get p0")
        .expect("p0 exists");
    p0.document.scenes[0].layers[1].x = 110.0;
    store
        .update_project(
            "p0",
            p0.document,
            p0.revision,
            UpdateProjectOptions::default(),
        )
        .await
        .expect("warmup edit");

    // Measure the 6 budgeted calls sequentially on `p0`.
    let counters = global_perf_counters();
    let mut costs = BTreeMap::new();

    // 1. status: read store + sync codes (no-op dirty check) + record turn call (1 state write)
    {
        let before = counters.snapshot();
        let _ = store.get_project("p0").await.expect("status get");
        let _ = store.list_projects().await.expect("status list");
        // No-op code sync must NOT write to disk.
        agent_state.update("p0", |_st| {}).await.expect("noop sync");
        // Recording call increments turn counter (1 state write).
        agent_state
            .update("p0", |st| {
                let turn = current_turn(st, 1_700_000_001_000);
                turn.calls += 1;
            })
            .await
            .expect("status turn");
        costs.insert("status".to_string(), counters.snapshot().delta(&before));
    }

    // 2. inspect: read store + record turn call
    {
        let before = counters.snapshot();
        let _ = store.get_project_readonly("p0").await.expect("inspect");
        agent_state
            .update("p0", |st| {
                let turn = current_turn(st, 1_700_000_002_000);
                turn.calls += 1;
            })
            .await
            .expect("inspect turn");
        costs.insert("inspect".to_string(), counters.snapshot().delta(&before));
    }

    // 3. check: read store + record turn call
    {
        let before = counters.snapshot();
        let _ = store.get_project("p0").await.expect("check");
        agent_state
            .update("p0", |st| {
                let turn = current_turn(st, 1_700_000_003_000);
                turn.calls += 1;
            })
            .await
            .expect("check turn");
        costs.insert("check".to_string(), counters.snapshot().delta(&before));
    }

    // 4. notes: read store + read agent state + record turn call
    {
        let before = counters.snapshot();
        let _ = store.get_project("p0").await.expect("notes");
        let _ = agent_state.read("p0").await.expect("notes read");
        agent_state
            .update("p0", |st| {
                let turn = current_turn(st, 1_700_000_004_000);
                turn.calls += 1;
            })
            .await
            .expect("notes turn");
        costs.insert("notes".to_string(), counters.snapshot().delta(&before));
    }

    // 5. look: read store + record look timestamp in agent state
    {
        let before = counters.snapshot();
        let _ = store.get_project_readonly("p0").await.expect("look");
        agent_state
            .update("p0", |st| {
                st.looks.insert("s1".to_string(), serde_json::json!(0));
                let turn = current_turn(st, 1_700_000_005_000);
                turn.calls += 1;
            })
            .await
            .expect("look turn");
        costs.insert("look".to_string(), counters.snapshot().delta(&before));
    }

    // 6. edit: read p0, mutate 1 layer, save store (MUST serialize ONLY 1 document even with 20
    // projects!), sync codes + record turn edit (<= 2 state writes).
    {
        let before = counters.snapshot();
        let mut entry = store
            .get_project("p0")
            .await
            .expect("edit get")
            .expect("p0");
        entry.document.scenes[0].layers[1].x = 120.0;
        store
            .update_project(
                "p0",
                entry.document,
                entry.revision,
                UpdateProjectOptions::default(),
            )
            .await
            .expect("edit update");
        // No-op sync codes write skipped by dirty check.
        agent_state.update("p0", |_st| {}).await.expect("sync");
        agent_state
            .update("p0", |st| {
                let turn = current_turn(st, 1_700_000_006_000);
                turn.calls += 1;
                turn.edits.push(serde_json::json!({ "rev": 3 }));
            })
            .await
            .expect("edit turn");
        costs.insert("edit".to_string(), counters.snapshot().delta(&before));
    }

    costs
}

#[tokio::test]
async fn perf_budget_o1_one_vs_twenty_projects() {
    let budget_path = PathBuf::from(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/perf-budget.json"
    ));
    let budget_text = fs::read_to_string(&budget_path).expect("read kino perf-budget.json");
    let budgets: BudgetFile = serde_json::from_str(&budget_text).expect("parse perf-budget.json");

    let one = run_call_costs(1).await;
    let twenty = run_call_costs(20).await;

    // Crucial O(1) invariant: 20 projects costs the EXACT SAME as 1 project on every counter
    // (excluding bytesWritten which scales with store.json total size).
    for verb in ["status", "inspect", "check", "notes", "look", "edit"] {
        let c1 = one[verb];
        let c20 = twenty[verb];
        assert_eq!(
            c20.store_parses, c1.store_parses,
            "{verb}: storeParses grew with project count"
        );
        assert_eq!(
            c20.store_writes, c1.store_writes,
            "{verb}: storeWrites grew with project count"
        );
        assert_eq!(
            c20.store_document_texts, c1.store_document_texts,
            "{verb}: storeDocumentTexts grew with project count (20={c20:?}, 1={c1:?})"
        );
        assert_eq!(
            c20.state_writes, c1.state_writes,
            "{verb}: stateWrites grew with project count"
        );
        assert_eq!(
            c20.font_registries_built, c1.font_registries_built,
            "{verb}: fontRegistriesBuilt grew with project count"
        );

        let limit = &budgets.calls[verb];
        assert!(
            c20.store_parses <= limit.store_parses,
            "{verb}: storeParses {} > {}",
            c20.store_parses,
            limit.store_parses
        );
        assert!(
            c20.store_writes <= limit.store_writes,
            "{verb}: storeWrites {} > {}",
            c20.store_writes,
            limit.store_writes
        );
        assert!(
            c20.store_document_texts <= limit.store_document_texts,
            "{verb}: storeDocumentTexts {} > {}",
            c20.store_document_texts,
            limit.store_document_texts
        );
        assert!(
            c20.state_writes <= limit.state_writes,
            "{verb}: stateWrites {} > {}",
            c20.state_writes,
            limit.state_writes
        );
        assert!(
            c20.font_registries_built <= limit.font_registries_built,
            "{verb}: fontRegistriesBuilt {} > {}",
            c20.font_registries_built,
            limit.font_registries_built
        );
    }

    // Explicitly assert the flagship edit invariant: 1 write, 1 serialized doc across 20 projects.
    assert_eq!(twenty["edit"].store_writes, 1);
    assert_eq!(twenty["edit"].store_document_texts, 1);
    assert_eq!(twenty["edit"].store_parses, 0);
}
