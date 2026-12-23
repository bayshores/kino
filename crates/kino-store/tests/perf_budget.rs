//! Counts what each real store operation costs, with 1 project and with 20. The tool calls built
//! from them are counted in `crates/kino-parity/tests/call_budget.rs`, against
//! `fixtures/perf-budget.json`.

use kino_schema::create_document;
use kino_store::{AgentStateStore, PerfSnapshot, ProjectStore, StoreResult, global_perf_counters};

/// Runs one operation and returns what it cost.
async fn cost_of<T>(operation: impl Future<Output = StoreResult<T>>) -> PerfSnapshot {
    let before = global_perf_counters().snapshot();
    operation.await.expect("store operation");
    let mut cost = global_perf_counters().snapshot().delta(&before);
    // The size of the file grows with what is in it. The number of writes must not.
    cost.store_bytes_written = 0;
    cost
}

async fn assert_operation_costs(projects: usize) {
    let dir = std::env::temp_dir().join(format!("kino-perf-budget-{}", uuid::Uuid::new_v4()));
    let store = ProjectStore::open(&dir).expect("open store");
    let agent_state = AgentStateStore::new(&dir);
    for number in 0..projects {
        let mut document = create_document();
        document.id = format!("p{number}");
        store.create_project(document, None).await.expect("create");
    }
    let mut project = store.get_project("p0").await.unwrap().expect("p0 exists");
    project.document.name = "Renamed".to_string();
    let add_call = |state: &mut kino_store::AgentState| {
        state.looks.insert("s1".to_string(), 1.into());
    };

    let nothing = PerfSnapshot::default();
    let one_save = PerfSnapshot {
        store_writes: 1,
        store_document_texts: 1,
        ..nothing
    };
    let one_state_write = PerfSnapshot {
        state_writes: 1,
        ..nothing
    };
    let save = store.update_project("p0", project.document, project.revision, Default::default());
    for (operation, cost, expected) in [
        ("get", cost_of(store.get_project("p0")).await, nothing),
        (
            "get readonly",
            cost_of(store.get_project_readonly("p0")).await,
            nothing,
        ),
        ("list", cost_of(store.list_projects()).await, nothing),
        ("save", cost_of(save).await, one_save),
        (
            "state change",
            cost_of(agent_state.update("p0", add_call)).await,
            one_state_write,
        ),
        ("state read", cost_of(agent_state.read("p0")).await, nothing),
        (
            "state unchanged",
            cost_of(agent_state.update("p0", |_| {})).await,
            nothing,
        ),
    ] {
        assert_eq!(
            cost, expected,
            "`{operation}` with {projects} projects costs more or less than it should. A read \
             writes nothing, and a save writes only its own project, once."
        );
    }
    let _ = std::fs::remove_dir_all(&dir);
}

#[tokio::test]
async fn store_operations_cost_the_same_with_one_and_twenty_projects() {
    assert_operation_costs(1).await;
    assert_operation_costs(20).await;
}
