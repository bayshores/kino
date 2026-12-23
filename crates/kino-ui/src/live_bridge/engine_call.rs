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
    let commands = include_str!("../live_bridge.rs");
    let commands = commands.split("\nmod tests {").next().unwrap_or_default();
    let renders = include_str!("renders.rs");
    for code in [commands, renders] {
        assert_eq!(code.matches(".call(").count(), 0, "use ask_engine");
    }
}
