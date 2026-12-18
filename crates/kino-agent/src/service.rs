//! Full `AgentService::call(verb, input, caller)` dispatch pipeline:
//! caller normalization, hold/stop/crew-lock gating, turn and step-log bookkeeping,
//! inbox drain, `next:` planner, 8k-token truncation guard, and live event emission.

use chrono::Utc;
use kino_store::current_turn;
use serde_json::{Map, Value, json};

use crate::AgentService;
use crate::check::handle_check;
use crate::edit::handle_edit;
use crate::history::handle_history;
use crate::inspect::handle_inspect;
use crate::library::handle_library;
use crate::look::handle_look;
use crate::notes::handle_notes;
use crate::project::handle_project;
use crate::render::handle_render;
use crate::status::handle_status;
use crate::stops::check_write_gate;
use crate::types::{AgentError, CallerContext, ToolResponse, ToolVerb};

/// Maximum UTF-8 byte length for a single agent response (~8,000 tokens at ~4 bytes/token).
pub const MAX_RESPONSE_BYTES: usize = 32_000;

/// Normalize caller identity defaults (never uses role names; defaults to `"Agent"`).
pub fn normalize_caller(caller: &CallerContext) -> CallerContext {
    let mut norm = caller.clone();
    if norm.channel.trim().is_empty() {
        norm.channel = "direct".to_string();
    }
    if let Some(name) = &norm.agent_name {
        let trimmed = name.trim();
        if trimmed.is_empty() {
            norm.agent_name = Some("Agent".to_string());
        } else {
            norm.agent_name = Some(trimmed.to_string());
        }
    } else {
        norm.agent_name = Some("Agent".to_string());
    }
    norm
}

/// Resolve the project ID targeted by an incoming call, if any.
pub fn resolve_call_project(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Option<String> {
    input
        .get("project")
        .or_else(|| input.get("projectId"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .or_else(|| caller.project_id.clone())
        .or_else(|| svc.current_project().read())
}

/// Determine whether a given `(verb, input)` mutates the project document and must pass write gates.
pub fn is_mutating_call(verb: ToolVerb, input: &Value) -> bool {
    match verb {
        ToolVerb::Status | ToolVerb::Inspect | ToolVerb::Look | ToolVerb::Library => false,
        ToolVerb::Edit => !input
            .get("dryRun")
            .or_else(|| input.get("dry_run"))
            .and_then(Value::as_bool)
            .unwrap_or(false),
        ToolVerb::Check => {
            input
                .get("autoFix")
                .or_else(|| input.get("auto_fix"))
                .and_then(Value::as_bool)
                .unwrap_or(false)
                || input
                    .get("fix")
                    .and_then(Value::as_str)
                    .is_some_and(|s| s.trim().eq_ignore_ascii_case("auto"))
        }
        ToolVerb::History => {
            let action = input
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("list")
                .trim()
                .to_ascii_lowercase();
            !matches!(action.as_str(), "list" | "diff")
        }
        ToolVerb::Render => {
            let action = input
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("render")
                .trim()
                .to_ascii_lowercase();
            !matches!(action.as_str(), "status" | "list" | "wait")
        }
        ToolVerb::Project => {
            let action = input
                .get("action")
                .and_then(Value::as_str)
                .unwrap_or("list")
                .trim()
                .to_ascii_lowercase();
            !matches!(action.as_str(), "list" | "open")
        }
        ToolVerb::Notes => {
            // Stop answers, unhold, list, inbox, summary, brief reads must work even while stopped/held.
            false
        }
    }
}

/// Truncate response text to `MAX_RESPONSE_BYTES` on a valid UTF-8 boundary so no agent reply
/// ever exceeds the 8,000-token budget.
pub fn enforce_token_budget(mut resp: ToolResponse) -> ToolResponse {
    if resp.text.len() > MAX_RESPONSE_BYTES {
        let suffix = "\n... (truncated to stay within 8,000-token budget)";
        let target = MAX_RESPONSE_BYTES.saturating_sub(suffix.len());
        let mut cut = target.min(resp.text.len());
        while cut > 0 && !resp.text.is_char_boundary(cut) {
            cut -= 1;
        }
        resp.text.truncate(cut);
        resp.text.push_str(suffix);
    }
    resp
}

/// Suggest a concise default `next:` step if the verb handler did not attach one.
fn default_next(verb: ToolVerb, ok: bool) -> Option<String> {
    if !ok {
        return None;
    }
    match verb {
        ToolVerb::Edit => Some("check {} or look {mode:\"sheet\"}".to_string()),
        ToolVerb::Check => Some("look {mode:\"sheet\"} or render {format:\"mp4\"}".to_string()),
        ToolVerb::Inspect => Some("edit {ops:[...]} or check {}".to_string()),
        ToolVerb::History => Some("status {}".to_string()),
        _ => None,
    }
}

/// Settles the project's waiting stop against the project as it is now (settleWaiting) and
/// returns the agent state after, or None when the project or the state cannot be read.
async fn settle_before_gate(svc: &AgentService, pid: &str) -> Option<kino_store::AgentState> {
    let entry = svc.store().get_project_readonly(pid).await.ok()??;
    let settings = svc.dashboard_state().settings();
    let work = crate::stops::work_print(&entry.document);
    svc.agent_state()
        .update(pid, |state| {
            crate::stops::settle_waiting(
                state,
                &settings,
                Some(&entry.document),
                entry.revision,
                Some(&work),
            );
            state.clone()
        })
        .await
        .ok()
}

/// Execute the complete agent dispatch pipeline for `AgentService::call`.
pub async fn dispatch(
    svc: &AgentService,
    verb: ToolVerb,
    input: Value,
    raw_caller: CallerContext,
) -> Result<ToolResponse, AgentError> {
    let caller = normalize_caller(&raw_caller);
    let project_id = resolve_call_project(svc, &input, &caller);

    // 1. Register/touch crew presence for this caller.
    let member = svc.crew().register_or_touch(
        caller.session_id.as_deref(),
        caller.agent_id.as_deref(),
        caller.agent_name.as_deref(),
        caller.client.as_deref(),
        project_id.as_deref(),
    );
    let scene_hint = input
        .get("scene")
        .or_else(|| input.get("sceneId"))
        .and_then(Value::as_str);
    let layer_hint = input
        .get("layer")
        .or_else(|| input.get("layerId"))
        .and_then(Value::as_str);
    let time_hint = input.get("at").and_then(Value::as_f64);
    let why_hint = input.get("why").and_then(Value::as_str);
    svc.crew().presence_start(
        svc,
        &member,
        project_id.as_deref(),
        verb.as_str(),
        scene_hint,
        layer_hint,
        time_hint,
        why_hint,
    );

    // 2. Enforce hold and checkpoint stop gates on mutating calls.
    if is_mutating_call(verb, &input) {
        let hold = svc.dashboard_state().hold();
        let mut state_for_gate = if let Some(pid) = &project_id {
            svc.agent_state().read(pid).await.unwrap_or_default()
        } else {
            Default::default()
        };
        // A stop about to block the write settles first: a round whose work moved on, that the
        // video no longer has, or that the settings now allow no longer blocks (settleWaiting).
        if let (Some(pid), Err(AgentError::Stopped(_))) = (
            &project_id,
            check_write_gate(&state_for_gate, &hold, &caller),
        ) && let Some(settled) = Box::pin(settle_before_gate(svc, pid)).await
        {
            state_for_gate = settled;
        }
        if let Err(gate_err) = check_write_gate(&state_for_gate, &hold, &caller) {
            svc.crew().presence_done(
                svc,
                &member,
                project_id.as_deref(),
                verb.as_str(),
                scene_hint,
                layer_hint,
                time_hint,
            );
            return Err(gate_err);
        }
    }

    // 3. Dispatch to the verb handler.
    let result = match verb {
        ToolVerb::Status => handle_status(svc, &input, &caller).await,
        ToolVerb::Edit => handle_edit(svc, &input, &caller).await,
        ToolVerb::Check => handle_check(svc, &input, &caller).await,
        ToolVerb::Inspect => handle_inspect(svc, &input, &caller).await,
        ToolVerb::Look => handle_look(svc, &input, &caller).await,
        ToolVerb::Render => handle_render(svc, &input, &caller).await,
        ToolVerb::Notes => handle_notes(svc, &input, &caller).await,
        ToolVerb::Library => handle_library(svc, &input, &caller).await,
        ToolVerb::Project => handle_project(svc, &input, &caller).await,
        ToolVerb::History => handle_history(svc, &input, &caller).await,
    };

    svc.crew().presence_done(
        svc,
        &member,
        project_id.as_deref(),
        verb.as_str(),
        scene_hint,
        layer_hint,
        time_hint,
    );
    svc.crew().record_call(
        &member,
        project_id.as_deref(),
        verb.as_str(),
        why_hint,
        result.as_ref().is_ok_and(|r| r.ok),
    );

    let mut resp = result?;

    // 4. Determine effective project ID (e.g. project create/open may return a project ID in data).
    let effective_pid = resp
        .data
        .get("project")
        .or_else(|| resp.data.get("projectId"))
        .and_then(Value::as_str)
        .map(String::from)
        .or(project_id);

    // 5. Single coalesced bookkeeping write per project call (respecting perf-budget stateWrites <= 1
    //    for read-only verbs and <= 2 for edits): turn count, step log, focus, and inbox drain.
    let mut drained_inbox: Vec<Value> = Vec::new();
    if let Some(pid) = &effective_pid {
        let now_ms = Utc::now().timestamp_millis();
        let verb_name = verb.as_str().to_string();
        let focus_update = resp
            .data
            .get("focusSceneId")
            .and_then(Value::as_str)
            .map(String::from);
        let ok_flag = resp.ok;
        let drains_inbox = caller.channel != "desktop";
        // References an inspire search found, kept on the turn for the app's live view.
        let inspire_found = if matches!(verb, ToolVerb::Library) {
            crate::inspire::found_entry(&input, &resp.data)
        } else {
            None
        };
        // An agent's inspire search or read, kept for the compare step (the person's are not).
        let keeps_compare = matches!(verb, ToolVerb::Library)
            && resp.ok
            && caller.channel != "desktop"
            && resp.data.get("topic").and_then(Value::as_str) == Some("inspire");
        // A full check's record (check.rs), saved here so the call writes its state once.
        let checked = resp
            .data
            .as_object_mut()
            .and_then(|data| data.remove(crate::check::CHECKED_KEY));
        // A deck status dealt (deck_notes.rs deck_for), saved in the same write.
        let dealt = resp
            .data
            .as_object_mut()
            .and_then(|data| data.remove(crate::deck_notes::DEALT_KEY));
        // A look at a layer's source (stop_lines.rs), written down in the same write.
        let source_look = resp
            .data
            .as_object_mut()
            .and_then(|data| data.remove(crate::stop_lines::SOURCE_LOOK_KEY));
        // The origin search a brief save ran (origin.rs), kept in the same write.
        let origin = resp
            .data
            .as_object_mut()
            .and_then(|data| data.remove(crate::origin::ORIGIN_KEY));

        if let Ok(inbox) = svc
            .agent_state()
            .update(pid, |draft| {
                let turn = current_turn(draft, now_ms);
                turn.calls += 1;
                if let Some(found) = &inspire_found {
                    crate::inspire::remember_found(turn, found.clone());
                }
                if keeps_compare {
                    crate::inspire::keep_for_compare(draft, &input, &resp.data);
                }

                // Update compact step log counter per verb.
                let step_log = draft
                    .step_log
                    .get_or_insert_with(|| Value::Object(Map::new()));
                if let Some(obj) = step_log.as_object_mut() {
                    let count = obj.get(&verb_name).and_then(Value::as_u64).unwrap_or(0);
                    obj.insert(verb_name.clone(), json!(count + 1));
                    obj.insert("lastVerb".to_string(), json!(verb_name));
                    obj.insert("lastOk".to_string(), json!(ok_flag));
                    obj.insert("updatedAt".to_string(), json!(Utc::now().to_rfc3339()));
                }

                if let Some(fid) = &focus_update {
                    draft.extra.insert("focus".to_string(), json!(fid));
                }
                if let Some(record) = &checked {
                    draft.checked = Some(record.clone());
                }
                if let Some(deck) = &dealt {
                    draft.deck = Some(deck.clone());
                }
                if let Some(seen) = &source_look {
                    crate::stop_lines::record_source_look(&mut draft.extra, seen);
                }
                if let Some(found) = &origin {
                    crate::origin::keep(draft, found);
                }

                // The inbox is for agents: the person's own calls from the app leave it for them.
                if !drains_inbox {
                    return Vec::new();
                }
                // A note the agent now reads is being worked on (shown as "working" in the app).
                let read_notes: Vec<String> = draft
                    .inbox
                    .iter()
                    .filter_map(|item| item.get("noteId").and_then(Value::as_str))
                    .map(ToString::to_string)
                    .collect();
                for note in draft.notes.iter_mut() {
                    let id = note.get("id").and_then(Value::as_str).unwrap_or("");
                    let open = matches!(
                        note.get("status").and_then(Value::as_str),
                        Some("open" | "new") | None
                    );
                    if open && read_notes.iter().any(|n| n.eq_ignore_ascii_case(id)) {
                        note["status"] = json!("seen");
                    }
                }
                std::mem::take(&mut draft.inbox)
            })
            .await
        {
            drained_inbox = inbox;
        }
    }

    // 6. Prepend any drained inbox messages so the agent never misses a person's action.
    if !drained_inbox.is_empty() {
        let notices: Vec<String> = drained_inbox
            .iter()
            .filter_map(|item| {
                item.get("text")
                    .and_then(Value::as_str)
                    .map(|t| format!("[inbox] {t}"))
            })
            .collect();
        if !notices.is_empty() {
            resp.text = format!("{}\n{}", notices.join("\n"), resp.text);
        }
        if let Some(obj) = resp.data.as_object_mut() {
            obj.insert("inbox".to_string(), Value::Array(drained_inbox));
        }
    }

    // 7. Fill `next:` if not set by the verb handler.
    if resp.next.is_none()
        && let Some(n) = default_next(verb, resp.ok)
    {
        resp.next = Some(n);
    }

    // 8. Enforce 8,000-token (~32 KB) truncation guard.
    resp = enforce_token_budget(resp);

    // 9. Emit activity event to broadcast channel, dashboard ring buffer, and `.events.jsonl`.
    let event = json!({
        "type": "agent_call",
        "verb": verb.as_str(),
        "projectId": effective_pid,
        "agent": member.name,
        "agentId": member.id,
        "channel": caller.channel,
        "ok": resp.ok,
        "at": Utc::now().to_rfc3339(),
    });
    svc.emit_event(event.clone());
    svc.dashboard_state().publish(event.clone(), true);
    if let Some(pid) = &effective_pid {
        let _ = svc.agent_state().record_event(pid, event.clone()).await;
    }
    resp.events.push(event);

    Ok(resp)
}
