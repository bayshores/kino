//! Makes the real tool calls through `AgentService` and holds each one to
//! `crates/kino-store/tests/fixtures/perf-budget.json`, with 1 project and with 20.

#![cfg(target_os = "macos")]

use std::fs;

use kino_agent::{AgentService, CallerContext, ServiceConfig, ToolVerb};
use kino_parity::repo_root;
use kino_store::global_perf_counters;
use serde_json::{Value, json};

/// Calls that cost more than their budget today. `look` saves what it saw (look.rs), and then the
/// service saves the call (service.rs): it should hand its record over and save once, as `check`
/// does. Fix a line and delete it; never add one.
const KNOWN_OVER: [(&str, &str, u64); 1] = [("look", "stateWrites", 2)];

/// What each budgeted call costs on the first of `projects` projects.
async fn call_costs(projects: usize) -> Value {
    let dir = std::env::temp_dir().join(format!("kino-call-budget-{}", uuid::Uuid::new_v4()));
    let service = AgentService::open(ServiceConfig::new(&dir)).expect("open the service");
    let caller = CallerContext::for_channel("test");
    let call = async |verb: ToolVerb, input: Value| {
        let answer = service.call(verb, input, caller.clone()).await;
        let answer = answer.unwrap_or_else(|e| panic!("{} was refused: {e}", verb.as_str()));
        assert!(answer.ok, "{} was refused: {}", verb.as_str(), answer.text);
    };

    for number in 0..projects {
        let id = format!("p{number}");
        let new = json!({ "action": "create", "id": id, "name": id, "duration": 4 });
        call(ToolVerb::Project, new).await;
        let layer = json!({ "op": "add_rect", "name": "Box", "width": 100, "height": 60 });
        call(ToolVerb::Edit, json!({ "project": id, "ops": [layer] })).await;
    }

    let mut costs = json!({});
    // The first rounds fill the caches. The last one is what a call costs from then on.
    for round in 0..3 {
        let moved = json!({ "op": "update_layer", "layer": "Box", "properties": { "x": round } });
        for (verb, input) in [
            (ToolVerb::Status, json!({ "project": "p0" })),
            (ToolVerb::Inspect, json!({ "project": "p0" })),
            (ToolVerb::Check, json!({ "project": "p0", "pixels": false })),
            (
                ToolVerb::Notes,
                json!({ "project": "p0", "action": "list" }),
            ),
            (
                ToolVerb::Look,
                json!({ "project": "p0", "mode": "frame", "t": 1 }),
            ),
            (ToolVerb::Edit, json!({ "project": "p0", "ops": [moved] })),
        ] {
            let before = global_perf_counters().snapshot();
            call(verb, input).await;
            costs[verb.as_str()] = json!(global_perf_counters().snapshot().delta(&before));
        }
    }
    let _ = fs::remove_dir_all(&dir);
    costs
}

#[tokio::test]
async fn real_tool_calls_stay_within_their_budgets() {
    let path = repo_root().join("crates/kino-store/tests/fixtures/perf-budget.json");
    let budgets: Value = serde_json::from_str(&fs::read_to_string(path).unwrap()).unwrap();
    let (one, twenty) = (call_costs(1).await, call_costs(20).await);

    let mut problems = Vec::new();
    for (verb, budget) in budgets["calls"].as_object().unwrap() {
        for (counter, most) in budget.as_object().unwrap() {
            let count = |costs: &Value| costs[verb][counter].as_u64().expect("a counted call");
            let (alone, among) = (count(&one), count(&twenty));
            if among != alone {
                problems.push(format!(
                    "{verb}: {counter} is {alone} with 1 project and {among} with 20. A call may \
                     only touch its own project."
                ));
            }
            let known = KNOWN_OVER
                .iter()
                .find(|(call, what, _)| call == verb && what == counter);
            if let Some((_, _, known)) = known {
                if alone != *known {
                    problems.push(format!(
                        "{verb}: {counter} is {alone}, and KNOWN_OVER says {known}. If it is now \
                         within its budget of {most}, delete that line. If it grew, undo that."
                    ));
                }
            } else if alone > most.as_u64().unwrap() {
                problems.push(format!(
                    "{verb}: {counter} is {alone}, the budget is {most}. Do that work once per \
                     call, or keep its result."
                ));
            }
        }
    }
    assert!(problems.is_empty(), "{}", problems.join("\n"));
}
