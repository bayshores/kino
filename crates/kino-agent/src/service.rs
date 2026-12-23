//! Full `AgentService::call(verb, input, caller)` dispatch pipeline:
//! caller normalization, hold/stop/crew-lock gating, turn and step-log bookkeeping,
//! inbox drain, `next:` planner, 8k-token truncation guard, and live event emission.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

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

/// Maximum estimated token budget for a single agent response.
pub const MAX_RESPONSE_TOKENS: usize = 8_000;

/// Character-per-token rates matching `kino-mcp::session` (2.1 for JSON, 2.5 for prose).
const JSON_CHARS_PER_TOKEN: f64 = 2.1;
const PROSE_CHARS_PER_TOKEN: f64 = 2.5;

/// Max preview characters kept when spilling an oversized response to disk (~4,700 JSON tokens).
const SPILL_HEAD_CHARS: usize = 10_000;

/// Bounded disk retention per `<data>/agent/out/<project>/` directory (oldest deleted first).
const MAX_SPILL_FILES_PER_DIR: usize = 32;
const MAX_SPILL_BYTES_PER_DIR: u64 = 8_000_000;

static SPILL_SEQ: AtomicU64 = AtomicU64::new(1);

/// Return true when `text` starts with `{` or `[` after leading whitespace.
fn looks_like_json(text: &str) -> bool {
    matches!(text.trim_start().as_bytes().first(), Some(b'{' | b'['))
}

/// Estimated tokens for `text` using JSON (2.1 chars/token) or prose (2.5 chars/token),
/// matching `kino-mcp::session::estimate_text_tokens`.
pub fn estimate_text_tokens(text: &str) -> usize {
    let rate = if looks_like_json(text) {
        JSON_CHARS_PER_TOKEN
    } else {
        PROSE_CHARS_PER_TOKEN
    };
    ((text.chars().count() as f64) / rate).ceil() as usize
}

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
/// ever exceeds the 8,000-token budget. Preserves `resp.next` intact.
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

fn safe_path_segment(raw: &str) -> String {
    let cleaned: String = raw
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    let trimmed = cleaned.trim_matches('_');
    if trimmed.is_empty() {
        "global".to_string()
    } else {
        trimmed.chars().take(64).collect()
    }
}

fn prune_spill_dir(dir: &Path) {
    prune_spill_dir_with_limits(dir, MAX_SPILL_FILES_PER_DIR, MAX_SPILL_BYTES_PER_DIR);
}

fn prune_spill_dir_with_limits(dir: &Path, max_files: usize, max_bytes: u64) {
    let Ok(read) = std::fs::read_dir(dir) else {
        return;
    };
    let mut files: Vec<(PathBuf, u64, std::time::SystemTime)> = Vec::new();
    for entry in read.flatten() {
        let path = entry.path();
        if let Ok(meta) = entry.metadata()
            && meta.is_file()
        {
            let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
            files.push((path, meta.len(), mtime));
        }
    }
    files.sort_by(|a, b| a.2.cmp(&b.2).then_with(|| a.0.cmp(&b.0)));
    let mut total_bytes: u64 = files.iter().map(|(_, len, _)| *len).sum();
    let mut remaining = files.len();
    for (path, len, _) in files {
        if remaining <= max_files && total_bytes <= max_bytes {
            break;
        }
        if std::fs::remove_file(&path).is_ok() {
            total_bytes = total_bytes.saturating_sub(len);
            remaining = remaining.saturating_sub(1);
        }
    }
}

fn truncate_chars_utf8(text: &str, max_chars: usize) -> &str {
    if text.chars().count() <= max_chars {
        return text;
    }
    let byte_end = text
        .char_indices()
        .nth(max_chars)
        .map(|(idx, _)| idx)
        .unwrap_or(text.len());
    &text[..byte_end]
}

/// Measure response text with [`estimate_text_tokens`] against the 8,000-token ceiling.
/// When exceeded, spills the full text to `<data_dir>/agent/out/<project>/<file>.txt`
/// (with bounded oldest-first cleanup), returns a compact head + file path, and always
/// preserves `resp.next` intact.
pub fn enforce_token_budget_with_spill(
    mut resp: ToolResponse,
    data_dir: &Path,
    project_id: Option<&str>,
    verb: ToolVerb,
) -> ToolResponse {
    let tokens = estimate_text_tokens(&resp.text);
    if tokens <= MAX_RESPONSE_TOKENS {
        return resp;
    }
    let saved_next = resp.next.clone();
    let bucket = safe_path_segment(project_id.unwrap_or("global"));
    let out_dir = data_dir.join("agent").join("out").join(bucket);
    let seq = SPILL_SEQ.fetch_add(1, Ordering::Relaxed);
    let ts = Utc::now().timestamp_millis();
    let file_path = out_dir.join(format!("{}-{ts}-{seq:06}.txt", verb.as_str()));

    let spilled_path = if std::fs::create_dir_all(&out_dir).is_ok()
        && std::fs::write(&file_path, resp.text.as_bytes()).is_ok()
    {
        prune_spill_dir(&out_dir);
        Some(file_path.display().to_string())
    } else {
        None
    };

    let was_json = looks_like_json(&resp.text);
    let suffix = match &spilled_path {
        Some(path) => {
            if let Some(obj) = resp.data.as_object_mut() {
                obj.insert("spilledTo".to_string(), json!(path));
                obj.insert("originalTokens".to_string(), json!(tokens));
            }
            format!(
                "\n... (full output spilled to {path}; {tokens} tokens > {MAX_RESPONSE_TOKENS} limit)"
            )
        }
        None => {
            format!("\n... (truncated to stay within 8,000-token budget; {tokens} tokens)")
        }
    };
    let header = if was_json {
        match &spilled_path {
            Some(path) => format!(
                "Response exceeded {MAX_RESPONSE_TOKENS}-token limit ({tokens} tokens); full JSON saved to {path}.\n"
            ),
            None => format!(
                "Response exceeded {MAX_RESPONSE_TOKENS}-token limit ({tokens} tokens); JSON preview truncated.\n"
            ),
        }
    } else {
        String::new()
    };
    let next_line = match saved_next
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        Some(n) => format!("\nnext: {n}"),
        None => String::new(),
    };
    // Keep prefix + preview + suffix + trailing `next:` strictly inside MAX_RESPONSE_TOKENS.
    let max_total_chars = ((MAX_RESPONSE_TOKENS as f64) * PROSE_CHARS_PER_TOKEN).floor() as usize;
    let overhead_chars =
        header.chars().count() + suffix.chars().count() + next_line.chars().count();
    let head_budget = SPILL_HEAD_CHARS.min(max_total_chars.saturating_sub(overhead_chars));
    let head = truncate_chars_utf8(&resp.text, head_budget);
    resp.text = format!("{header}{head}{suffix}{next_line}");
    resp.next = saved_next;
    resp
}

/// Suggest a single valid-JSON default `next:` step if the verb handler did not attach one.
fn default_next(verb: ToolVerb, ok: bool) -> Option<String> {
    if !ok {
        return None;
    }
    match verb {
        ToolVerb::Edit => Some("check {}".to_string()),
        ToolVerb::Check => Some("look {\"mode\":\"sheet\"}".to_string()),
        ToolVerb::Inspect => Some("check {}".to_string()),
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
    // Box each handler future so `AgentService::call` keeps a tiny stack frame in debug builds.
    let result = match verb {
        ToolVerb::Status => Box::pin(handle_status(svc, &input, &caller)).await,
        ToolVerb::Edit => Box::pin(handle_edit(svc, &input, &caller)).await,
        ToolVerb::Check => Box::pin(handle_check(svc, &input, &caller)).await,
        ToolVerb::Inspect => Box::pin(handle_inspect(svc, &input, &caller)).await,
        ToolVerb::Look => Box::pin(handle_look(svc, &input, &caller)).await,
        ToolVerb::Render => Box::pin(handle_render(svc, &input, &caller)).await,
        ToolVerb::Notes => Box::pin(handle_notes(svc, &input, &caller)).await,
        ToolVerb::Library => Box::pin(handle_library(svc, &input, &caller)).await,
        ToolVerb::Project => Box::pin(handle_project(svc, &input, &caller)).await,
        ToolVerb::History => Box::pin(handle_history(svc, &input, &caller)).await,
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
    if caller.channel != "desktop" {
        svc.crew().record_call(
            &member,
            project_id.as_deref(),
            verb.as_str(),
            why_hint,
            result.as_ref().is_ok_and(|r| r.ok),
            result
                .as_ref()
                .ok()
                .filter(|r| r.ok)
                .and_then(|r| crate::crew::call_result_line(verb.as_str(), &r.data)),
        );
    }

    let mut resp = result?;
    crate::signal::attach(&mut resp);
    // Kept for the app: the last answer that stopped the agent, gone once a change is saved.
    let stopped = (caller.channel != "desktop").then(|| {
        let signal = resp.data.get("signal")?;
        let words = resp.text.lines().next().unwrap_or_default();
        let words = truncate_chars_utf8(words, 300);
        Some(json!({ "signal": signal, "verb": verb.as_str(), "words": words, "at": Utc::now().to_rfc3339() }))
    });
    let goes_on = resp.ok && is_mutating_call(verb, &input);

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
        // An allowed call runs with no agent reading its answer: the lines wait for the agent.
        let drains_inbox = !crate::notes::by_person(&caller) && caller.channel != "approved";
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

                match &stopped {
                    Some(Some(stop)) => {
                        let key = crate::attention::LAST_STOP.to_string();
                        draft.extra.insert(key, stop.clone());
                    }
                    Some(None) if goes_on => {
                        draft.extra.remove(crate::attention::LAST_STOP);
                    }
                    _ => {}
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

    // 8. Enforce 8,000-token ceiling with spillover to disk while preserving `next:`.
    resp = enforce_token_budget_with_spill(
        resp,
        &svc.config().data_dir,
        effective_pid.as_deref(),
        verb,
    );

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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimate_text_tokens_uses_json_and_prose_rates() {
        let json_text = format!("{{\"a\":\"{}\"}}", "x".repeat(200)); // 208 chars / 2.1 = 100
        assert_eq!(estimate_text_tokens(&json_text), 100);
        let prose_text = "word ".repeat(50); // 250 chars / 2.5 = 100
        assert_eq!(estimate_text_tokens(&prose_text), 100);
    }

    #[test]
    fn default_next_emits_single_valid_json_calls() {
        for verb in ToolVerb::ALL {
            if let Some(next) = default_next(verb, true) {
                assert!(!next.contains(" or "), "{verb}: {next}");
                let (_, args) = next.split_once(' ').expect("verb + json");
                let v: Value = serde_json::from_str(args).expect("valid json");
                assert!(v.is_object(), "{verb}: {next}");
            }
        }
    }

    #[test]
    fn spill_writes_full_body_keeps_next_and_prunes_oldest() {
        let dir = std::env::temp_dir().join(format!("kino-spill-test-{}", uuid::Uuid::new_v4()));
        let big = format!("{{\"items\":[{}]}}", "\"x\",".repeat(7_000));
        assert!(estimate_text_tokens(&big) > MAX_RESPONSE_TOKENS);

        let resp = ToolResponse::ok(json!({}), big.clone()).with_next("status {}");
        let out = enforce_token_budget_with_spill(resp, &dir, Some("proj-1"), ToolVerb::Inspect);
        assert_eq!(out.next.as_deref(), Some("status {}"));
        assert!(
            !looks_like_json(&out.text),
            "spilled JSON must return a prose header, not malformed JSON: {}",
            &out.text[..out.text.len().min(80)]
        );
        assert!(
            out.text.ends_with("\nnext: status {}"),
            "spilled JSON must keep next: as trailing line: {}",
            &out.text[out.text.len().saturating_sub(80)..]
        );
        assert!(estimate_text_tokens(&out.text) <= MAX_RESPONSE_TOKENS);
        let first_path = PathBuf::from(out.data["spilledTo"].as_str().expect("spilledTo path"));
        let saved = std::fs::read_to_string(&first_path).expect("read spilled file");
        assert_eq!(saved, big);

        // Even with a huge `next:` string, total spilled response stays inside MAX_RESPONSE_TOKENS.
        let huge_next = format!("edit {{\"note\":\"{}\"}}", "n".repeat(4_000));
        let out_huge = enforce_token_budget_with_spill(
            ToolResponse::ok(json!({}), big.clone()).with_next(huge_next),
            &dir,
            Some("proj-1"),
            ToolVerb::Inspect,
        );
        assert!(
            estimate_text_tokens(&out_huge.text) <= MAX_RESPONSE_TOKENS,
            "tokens={}",
            estimate_text_tokens(&out_huge.text)
        );

        // Exceed retention cap and confirm the *oldest* files were deleted and newest kept.
        let mut paths = vec![
            first_path,
            PathBuf::from(out_huge.data["spilledTo"].as_str().expect("huge path")),
        ];
        for _ in 0..(MAX_SPILL_FILES_PER_DIR + 4) {
            let r = ToolResponse::ok(json!({}), big.clone());
            let spilled =
                enforce_token_budget_with_spill(r, &dir, Some("proj-1"), ToolVerb::Inspect);
            paths.push(PathBuf::from(
                spilled.data["spilledTo"].as_str().expect("spilled path"),
            ));
        }
        let spill_dir = dir.join("agent/out/proj-1");
        let count = std::fs::read_dir(&spill_dir)
            .expect("read spill dir")
            .count();
        assert_eq!(count, MAX_SPILL_FILES_PER_DIR, "count={count}");
        let dropped_count = paths.len() - MAX_SPILL_FILES_PER_DIR;
        for old in &paths[..dropped_count] {
            assert!(
                !old.exists(),
                "oldest spill file should be deleted: {old:?}"
            );
        }
        for recent in &paths[dropped_count..] {
            assert!(
                recent.exists(),
                "newest spill file should be kept: {recent:?}"
            );
        }

        // Byte-cap pruning also deletes oldest files first.
        let byte_dir = dir.join("byte-cap");
        std::fs::create_dir_all(&byte_dir).expect("mkdir byte_dir");
        let b1 = byte_dir.join("001.txt");
        let b2 = byte_dir.join("002.txt");
        let b3 = byte_dir.join("003.txt");
        std::fs::write(&b1, vec![b'a'; 100]).expect("b1");
        std::fs::write(&b2, vec![b'b'; 100]).expect("b2");
        std::fs::write(&b3, vec![b'c'; 100]).expect("b3");
        prune_spill_dir_with_limits(&byte_dir, 10, 200);
        assert!(!b1.exists(), "oldest file must be evicted for byte cap");
        assert!(b2.exists() && b3.exists(), "newest files must be retained");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
