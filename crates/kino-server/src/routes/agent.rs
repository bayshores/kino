//! The agent door: one address per tool (`POST /api/agent/{verb}`).

use std::str::FromStr;

use axum::Json;
use axum::extract::{Path as AxumPath, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use kino_agent::{CallerContext, ToolVerb};
use serde_json::{Value, json};

use crate::ServerState;
use crate::auth::{
    ApiError, HEADER_AGENT, HEADER_CLIENT, HEADER_SESSION, authorize_request, require_owner,
};

/// Whether this call answers a question kino put to the person. `asked` is the person's click in
/// the app their agent runs in, carried by kino's MCP server, so it may answer and nothing else:
/// any other call under that name counts as an agent's and asks first.
fn answers_a_question(verb: ToolVerb, input: &Value) -> bool {
    let action = input["action"].as_str().unwrap_or_default();
    verb == ToolVerb::Notes && matches!(action, "approve" | "reject" | "unhold")
}

pub(super) async fn agent_verb_handler(
    State(state): State<ServerState>,
    headers: HeaderMap,
    AxumPath(verb_str): AxumPath<String>,
    body: Option<Json<Value>>,
) -> Result<Response, ApiError> {
    let access = authorize_request(&headers, None, &state).await?;
    require_owner(&access)?;

    let verb = ToolVerb::from_str(&verb_str)?;
    let mut input = body.map(|Json(v)| v).unwrap_or_else(|| json!({}));

    let channel = headers
        .get("x-kino-channel")
        .and_then(|v| v.to_str().ok())
        .map(str::trim)
        // This door is for agents: a header cannot make a call the app's own ("desktop").
        .filter(|channel| {
            matches!(*channel, "mcp" | "cli" | "http")
                || (*channel == "asked" && answers_a_question(verb, &input))
        })
        .unwrap_or("http");
    let mut caller = CallerContext::for_channel(channel);
    caller.session_id = headers
        .get(HEADER_SESSION)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    caller.client = headers
        .get(HEADER_CLIENT)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    caller.agent_id = headers
        .get(HEADER_AGENT)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    caller.agent_name = headers
        .get("x-kino-agent-name")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);
    caller.cwd = headers
        .get("x-kino-cwd")
        .and_then(|v| v.to_str().ok())
        .map(str::to_string);

    if let Some(obj) = input.as_object_mut() {
        if caller.client.is_none()
            && let Some(c) = obj
                .remove("client")
                .and_then(|v| v.as_str().map(str::to_string))
        {
            caller.client = Some(c);
        }
        if let Some(pid) = obj.get("project").and_then(Value::as_str) {
            caller.project_id = Some(pid.to_string());
        }
    }

    match state.service.call(verb, input, caller).await {
        Ok(resp) => Ok(Json(resp).into_response()),
        Err(err) => {
            let api_err = ApiError::from(err);
            Ok(api_err.into_response())
        }
    }
}
