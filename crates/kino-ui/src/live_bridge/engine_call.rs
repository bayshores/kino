//! The one way an app command calls the engine.

use kino_agent::{AgentService, ToolResponse, ToolVerb};
use serde_json::Value;

use super::desktop_caller;

/// Calls `tool` for the person, on `project`. The engine says no in two ways: an error, and an
/// answer that is not `ok`. Both are an `Err` with the engine's own words here, so a command
/// cannot take a refusal for success.
pub(super) async fn ask_engine(
    service: &AgentService,
    tool: ToolVerb,
    input: Value,
    project: Option<String>,
) -> Result<ToolResponse, String> {
    match service.call(tool, input, desktop_caller(project)).await {
        Ok(reply) if reply.ok => Ok(reply),
        Ok(refusal) => Err(refusal.text),
        Err(err) => Err(err.to_string()),
    }
}

#[test]
fn every_app_command_calls_the_engine_here() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let topics = std::fs::read_dir(src.join("live_bridge")).expect("the topics");
    let mut files: Vec<_> = topics.map(|entry| entry.expect("a topic").path()).collect();
    files.push(src.join("live_bridge.rs"));
    for file in files {
        if file.ends_with("engine_call.rs") || file.ends_with("command_tests.rs") {
            continue;
        }
        let code = std::fs::read_to_string(&file).expect("read it");
        let code = code.split("\nmod tests {").next().unwrap_or_default();
        let calls = code.matches(".call(").count();
        assert_eq!(calls, 0, "use ask_engine in {}", file.display());
    }
}
