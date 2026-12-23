//! `notes` verb handler covering the actions in `NOTES_ACTIONS` (plus `reactions` batch intake).
//! `answer` records the person's chat reply (stop_answer.rs), `publish` answers the platform
//! facts (publish.rs) and `deck` deals and swaps the project's hand (deck_notes.rs). `helper` and
//! `judge {videos}` are refused with the reason: this app has no helper launcher or blind picks
//! screen yet.

use chrono::Utc;
use kino_store::{ApprovalAnswer, CommentActor, MAX_BOARDS, MAX_NOTES, NewCommentInput};
use serde_json::{Value, json};

use crate::AgentService;
use crate::call_target::need_project;
use crate::note::{Note, NoteFrom, NoteStatus};
use crate::reactions::{mark_reactions_read, record_reactions, summarize_reactions};
use crate::stops::StopDecision;
use crate::tries::{
    create_try_round, list_tries, pick_try_option, record_judge_pair, summary_lines,
};
use crate::types::{AgentError, CallerContext, ToolResponse};

/// All 34 canonical `notes` actions.
pub const NOTES_ACTIONS: [&str; 35] = [
    "list",
    "add",
    "reply",
    "resolve",
    "reopen",
    "dismiss",
    "delete",
    "pin",
    "unpin",
    "hold",
    "unhold",
    "approve",
    "reject",
    "checkpoint",
    "clear_stop",
    "board",
    "brief",
    "tries",
    "pick",
    "judge",
    "inbox",
    "ack",
    "summary",
    "intents",
    "viewer",
    "critique",
    "verdict",
    "answer",
    "wait",
    "withdraw",
    "plan_done",
    "helper",
    "release",
    "publish",
    "deck",
];

fn closest_action(raw: &str) -> Option<&'static str> {
    let mut best: Option<(&'static str, usize)> = None;
    for action in NOTES_ACTIONS {
        let d = strsim::levenshtein(raw, action);
        if d <= 3 && best.is_none_or(|(_, bd)| d < bd) {
            best = Some((action, d));
        }
    }
    best.map(|(a, _)| a)
}

fn require_id<'a>(input: &'a Value, action: &str) -> Result<&'a str, AgentError> {
    input
        .get("id")
        .or_else(|| input.get("noteId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AgentError::InvalidInput(format!("{action} requires an id.")))
}

fn author_name(input: &Value, caller: &CallerContext) -> String {
    input
        .get("author")
        .or_else(|| input.get("by"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string)
        .or_else(|| caller.agent_name.clone())
        .or_else(|| caller.agent_id.clone())
        .unwrap_or_else(|| caller.channel.clone())
}

pub(crate) async fn emit_project_event(
    svc: &AgentService,
    project_id: &str,
    event: Value,
) -> Value {
    svc.emit_event(event.clone());
    let _ = svc
        .agent_state()
        .record_event(project_id, event.clone())
        .await;
    event
}

/// Dispatch all 27 `notes` actions persisted via `kino_store` agent/dashboard state.
pub async fn handle_notes(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let raw_action = input
        .get("action")
        .and_then(Value::as_str)
        .unwrap_or("list")
        .trim()
        .to_ascii_lowercase();

    // Global dashboard hold actions do not strictly require a project ID.
    if raw_action == "hold" {
        return action_hold(svc, input, true).await;
    }
    if raw_action == "unhold" {
        return action_unhold(svc, input, caller).await;
    }
    // Blind comparison picks: pairs of videos the user picks between in the app.
    if raw_action == "judge" && (input.get("videos").is_some() || input.get("pair_id").is_some()) {
        return Ok(ToolResponse::error(
            "unavailable",
            "This kino has no blind picks screen: judge {videos} cannot queue pairs here. Show the versions with notes {action:\"try\"} instead.",
        ));
    }

    let project_id = need_project(svc, input, caller)?;
    if by_person(caller) && PERSON_SAYS.contains(&raw_action.as_str()) {
        crate::nobody::person_answered(svc, &project_id).await;
    }

    match raw_action.as_str() {
        "list" | "get" => action_list(svc, &project_id, input).await,
        "set_plan" | "set-plan" | "plan" | "plan_done" => {
            action_set_plan(svc, &project_id, input, caller).await
        }
        "approve_plan" | "approve-plan" => action_approve_plan(svc, &project_id, caller).await,
        "answer" => {
            Box::pin(crate::stop_answer::notes_answer(
                svc,
                &project_id,
                input,
                caller,
            ))
            .await
        }
        "wait" => crate::stop_wait::notes_wait(svc, &project_id, input).await,
        "withdraw" => action_withdraw(svc, &project_id, input).await,
        "helper" | "release" => action_crew(svc, &project_id, input, caller, &raw_action),
        "publish" => crate::publish::notes_publish(svc, &project_id, input).await,
        "deck" => Box::pin(crate::deck_notes::notes_deck(svc, &project_id, input)).await,
        "add" => action_add(svc, &project_id, input, caller).await,
        "reply" => action_reply(svc, &project_id, input, caller).await,
        "resolve" => action_resolve(svc, &project_id, input, caller).await,
        "reopen" => action_reopen(svc, &project_id, input, caller).await,
        "always" => action_always(svc, &project_id, input, caller).await,
        "keep" => action_keep(svc, &project_id, input, caller).await,
        "stopped" => action_stopped(svc, &project_id, input, caller).await,
        "needs" => action_needs(svc, &project_id, input, caller).await,
        "dismiss" => {
            action_status_change(
                svc,
                &project_id,
                input,
                NoteStatus::Dismissed,
                "note_dismissed",
                false,
            )
            .await
        }
        "delete" => action_delete(svc, &project_id, input).await,
        "pin" => action_pin(svc, &project_id, input, true).await,
        "unpin" => action_pin(svc, &project_id, input, false).await,
        "approve" | "reject" => {
            action_approval_decision(svc, &project_id, input, caller, raw_action == "approve").await
        }
        "stop" | "checkpoint" => {
            Box::pin(crate::stop_ask::notes_checkpoint(
                svc,
                &project_id,
                input,
                caller,
            ))
            .await
        }
        "clear_stop" | "clear-stop" => action_clear_stop(svc, &project_id, input).await,
        "board" => action_board(svc, &project_id, input).await,
        "brief" => action_brief(svc, &project_id, input, caller).await,
        "tries" | "try" | "ask" => action_tries(svc, &project_id, input).await,
        "pick" => action_pick(svc, &project_id, input).await,
        "judge" => action_judge(svc, &project_id, input).await,
        "inbox" => action_inbox(svc, &project_id).await,
        "ack" => action_ack(svc, &project_id, input).await,
        "summary" => action_summary(svc, &project_id).await,
        "reactions" => action_reactions(svc, &project_id, input).await,
        "intents" => Box::pin(crate::viewer::notes_intents(svc, &project_id, input)).await,
        "viewer" => Box::pin(crate::viewer::notes_viewer(svc, &project_id, input)).await,
        "critique" => Box::pin(crate::critique::notes_critique(svc, &project_id, input)).await,
        "verdict" => {
            let by = if caller.channel == "desktop" {
                "you"
            } else {
                "agent"
            };
            Box::pin(crate::viewer::notes_verdict(svc, &project_id, input, by)).await
        }
        other => {
            let hint = closest_action(other)
                .map(|a| format!(" Did you mean \"{a}\"?"))
                .unwrap_or_default();
            Err(AgentError::InvalidInput(format!(
                "Unknown notes action \"{other}\".{hint} Valid actions: {}.",
                NOTES_ACTIONS.join(", ")
            )))
        }
    }
}

async fn action_list(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let state = svc.agent_state().read(project_id).await?;
    let status_filter = input
        .get("status")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_lowercase());
    let include_all = input.get("all").and_then(Value::as_bool).unwrap_or(false);

    let filtered: Vec<Value> = state
        .notes
        .iter()
        .filter(|n| {
            let st = n.get("status").and_then(Value::as_str).unwrap_or("open");
            match status_filter.as_deref() {
                // Both words mean unread: an older kino saved "new".
                Some("open" | "new") => crate::note::is_unread(n),
                Some(wanted) => st.eq_ignore_ascii_case(wanted),
                None => include_all || crate::note::is_unread(n),
            }
        })
        .cloned()
        .collect();

    let mut lines = vec![format!(
        "{} note(s) shown (of {} total).",
        filtered.len(),
        state.notes.len()
    )];
    for n in filtered.iter().rev().take(20) {
        let id = n.get("id").and_then(Value::as_str).unwrap_or("?");
        let st = n.get("status").and_then(Value::as_str).unwrap_or("open");
        let pin = if n.get("pinned").and_then(Value::as_bool).unwrap_or(false) {
            " [pinned]"
        } else {
            ""
        };
        let text = n.get("text").and_then(Value::as_str).unwrap_or("");
        let spot = n.get("area").map(area_words).unwrap_or_default();
        lines.push(format!("- {id} ({st}){pin}{spot}: {text}"));
    }

    Ok(ToolResponse::ok(
        json!({
            "projectId": project_id,
            "notes": filtered,
            "total": state.notes.len(),
        }),
        lines.join("\n"),
    ))
}

async fn action_add(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let text = input
        .get("text")
        .or_else(|| input.get("message"))
        .or_else(|| input.get("body"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AgentError::InvalidInput("add requires non-empty text.".to_string()))?;

    let author = author_name(input, caller);
    let pinned = input
        .get("pin")
        .or_else(|| input.get("pinned"))
        .or_else(|| input.get("always"))
        .and_then(Value::as_bool)
        .unwrap_or(false);
    // range: the stretch of time the note is about ("from 2.1 to 3.4 s"); it starts at time.
    let range = note_range(input.get("range"))?;
    let time = range.map(|(start, _)| start).or_else(|| {
        input
            .get("time")
            .or_else(|| input.get("at"))
            .or_else(|| input.get("t"))
            .and_then(Value::as_f64)
    });
    let scene_id = input
        .get("scene")
        .or_else(|| input.get("sceneId"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let layer_id = input
        .get("layer")
        .or_else(|| input.get("layerId"))
        .and_then(Value::as_str)
        .map(ToString::to_string);
    let tags = input.get("tags").cloned().unwrap_or_else(|| json!([]));
    // area: the part of the frame the note points at, in scene pixels; point: the clicked spot.
    let area = note_area(input.get("area"))?;
    let point =
        note_point(input.get("point"))?.or_else(|| area.map(|[x, y, w, h]| [x + w / 2, y + h / 2]));

    let note = svc
        .agent_state()
        .update(project_id, |state| {
            let id = format!("N{}", state.next_note);
            state.next_note += 1;
            let now = Utc::now().to_rfc3339();
            let mut item = Note {
                id,
                status: NoteStatus::Open,
                from: Some(if by_person(caller) {
                    NoteFrom::You
                } else {
                    NoteFrom::Agent
                }),
                author: Some(author.clone()),
                text: text.to_string(),
                extra: Default::default(),
            }
            .to_value();
            for (key, value) in [
                ("pinned", json!(pinned)),
                ("always", json!(pinned)),
                ("sceneId", json!(scene_id)),
                ("layerId", json!(layer_id)),
                ("time", json!(time)),
                ("tags", tags.clone()),
                ("replies", json!([])),
                ("createdAt", json!(now)),
                ("updatedAt", json!(now)),
            ] {
                item[key] = value;
            }
            if let Some((start, end)) = range {
                item["range"] = json!([start, end]);
            }
            if let Some([x, y, width, height]) = area {
                item["area"] = json!({ "x": x, "y": y, "width": width, "height": height });
            }
            if let Some([x, y]) = point {
                item["point"] = json!({ "x": x, "y": y });
            }
            state.notes.push(item.clone());
            if state.notes.len() > MAX_NOTES {
                let drop_n = state.notes.len() - MAX_NOTES;
                state.notes.drain(0..drop_n);
            }
            item
        })
        .await?;

    // Optionally mirror into persisted store comments when requested.
    if input.get("comment").and_then(Value::as_bool) == Some(true) {
        let comment_in = NewCommentInput {
            text: text.to_string(),
            author: Some(author),
            scene_id: scene_id.clone(),
            time,
            layer_id: layer_id.clone(),
            ..Default::default()
        };
        let _ = svc
            .store()
            .add_comment(project_id, &comment_in, &CommentActor::local_owner())
            .await;
    }

    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": "note_added", "projectId": project_id, "note": note }),
    )
    .await;
    let id = note.get("id").and_then(Value::as_str).unwrap_or("?");
    let mut place = range
        .map(|(start, end)| format!(" @{}-{}", trim_secs(start), trim_secs(end)))
        .unwrap_or_default();
    if let Some(area) = note.get("area") {
        place.push_str(&area_words(area));
    }
    Ok(ToolResponse::ok(
        json!({ "projectId": project_id, "note": note }),
        format!("Added note {id}{place}: \"{text}\""),
    )
    .with_events(vec![event]))
}

/// A note's `range`: [start, end] seconds, start before end.
fn note_range(value: Option<&Value>) -> Result<Option<(f64, f64)>, AgentError> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let pair = value.as_array().and_then(|items| match items.as_slice() {
        [a, b] => Some((a.as_f64()?, b.as_f64()?)),
        _ => None,
    });
    match pair {
        Some((start, end))
            if start.is_finite() && end.is_finite() && start >= 0.0 && end > start =>
        {
            Ok(Some((start, end)))
        }
        _ => Err(AgentError::InvalidInput(
            "range is [start, end] in seconds, start before end.".to_string(),
        )),
    }
}

/// A note's `area`: {x, y, width, height} in scene pixels, whole numbers, at least 1×1.
fn note_area(value: Option<&Value>) -> Result<Option<[i64; 4]>, AgentError> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let num = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
            .map(|n| n.round() as i64)
    };
    match (num("x"), num("y"), num("width"), num("height")) {
        (Some(x), Some(y), Some(w), Some(h)) if w >= 1 && h >= 1 => Ok(Some([x, y, w, h])),
        _ => Err(AgentError::InvalidInput(
            "area is {x, y, width, height} in scene pixels.".to_string(),
        )),
    }
}

/// A note's `point`: the {x, y} spot on the frame, in scene pixels.
fn note_point(value: Option<&Value>) -> Result<Option<[i64; 2]>, AgentError> {
    let Some(value) = value.filter(|v| !v.is_null()) else {
        return Ok(None);
    };
    let num = |key: &str| {
        value
            .get(key)
            .and_then(Value::as_f64)
            .filter(|n| n.is_finite())
            .map(|n| n.round() as i64)
    };
    match (num("x"), num("y")) {
        (Some(x), Some(y)) => Ok(Some([x, y])),
        _ => Err(AgentError::InvalidInput(
            "point is {x, y} in scene pixels.".to_string(),
        )),
    }
}

/// " area 640,360 1×1": where on the frame a note points, for the agent's lines.
fn area_words(area: &Value) -> String {
    let n = |key: &str| area.get(key).and_then(Value::as_i64).unwrap_or(0);
    format!(" area {},{} {}×{}", n("x"), n("y"), n("width"), n("height"))
}

/// 2.1 stays 2.1, 3.0 reads 3.
fn trim_secs(secs: f64) -> String {
    let rounded = (secs * 100.0).round() / 100.0;
    format!("{rounded}")
}

async fn action_reply(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let id = require_id(input, "reply")?;
    let text = input
        .get("text")
        .or_else(|| input.get("message"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AgentError::InvalidInput("reply requires non-empty text.".to_string()))?;
    let author = author_name(input, caller);
    let from_agent = !by_person(caller);

    let updated = svc
        .agent_state()
        .update(project_id, |state| {
            let note = state.notes.iter_mut().find(|n| {
                n.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|nid| nid.eq_ignore_ascii_case(id))
            })?;
            let now = Utc::now().to_rfc3339();
            let reply = json!({ "author": author, "text": text, "at": now });
            // The agent's reply says it fixed the note; the person then looks (Looks good / Not yet).
            let resolved = Note::read(note).is_some_and(|n| n.status == NoteStatus::Resolved);
            if from_agent && !resolved {
                note["status"] = json!(NoteStatus::Addressed);
            }
            if let Some(map) = note.as_object_mut() {
                if let Some(arr) = map
                    .entry("replies".to_string())
                    .or_insert_with(|| json!([]))
                    .as_array_mut()
                {
                    arr.push(reply);
                }
                map.insert("updatedAt".to_string(), json!(now));
            }
            Some(note.clone())
        })
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("No note \"{id}\".")))?;

    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": "note_replied", "projectId": project_id, "note": updated }),
    )
    .await;
    Ok(ToolResponse::ok(
        json!({ "projectId": project_id, "note": updated }),
        format!("Replied to {id}: \"{text}\""),
    )
    .with_events(vec![event]))
}

async fn action_resolve(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let id = require_id(input, "resolve")?;
    if id.eq_ignore_ascii_case("reactions") {
        let cleared = svc
            .agent_state()
            .update(project_id, mark_reactions_read)
            .await?;
        let event = emit_project_event(
            svc,
            project_id,
            json!({ "type": "reactions_read", "projectId": project_id, "count": cleared }),
        )
        .await;
        return Ok(ToolResponse::ok(
            json!({ "projectId": project_id, "reactionsMarkedRead": cleared }),
            format!("Marked {cleared} reaction(s) as read."),
        )
        .with_events(vec![event]));
    }
    action_status_change(
        svc,
        project_id,
        input,
        NoteStatus::Resolved,
        "note_resolved",
        by_person(caller),
    )
    .await
}

async fn action_status_change(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    new_status: NoteStatus,
    event_type: &str,
    person: bool,
) -> Result<ToolResponse, AgentError> {
    let status = json!(new_status);
    let word = status.as_str().unwrap_or("");
    let id = require_id(input, word)?;
    let reason = input
        .get("reason")
        .or_else(|| input.get("text"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let updated = svc
        .agent_state()
        .update(project_id, |state| {
            let note = state.notes.iter_mut().find(|n| {
                n.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|nid| nid.eq_ignore_ascii_case(id))
            })?;
            let now = Utc::now().to_rfc3339();
            if let Some(map) = note.as_object_mut() {
                map.insert("status".to_string(), status.clone());
                map.insert("updatedAt".to_string(), json!(now));
                // Closing a note ends it, also one that held for the whole video.
                if new_status == NoteStatus::Resolved && person {
                    map.insert("always".to_string(), json!(false));
                    map.insert("pinned".to_string(), json!(false));
                    map.remove("keep");
                }
                if let Some(ref r) = reason {
                    map.insert("resolution".to_string(), json!(r));
                }
            }
            Some(note.clone())
        })
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("No note \"{id}\".")))?;

    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": event_type, "projectId": project_id, "note": updated }),
    )
    .await;
    Ok(ToolResponse::ok(
        json!({ "projectId": project_id, "note": updated }),
        format!("Note {id} marked {word}."),
    )
    .with_events(vec![event]))
}

async fn action_delete(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let id = require_id(input, "delete")?;
    let removed = svc
        .agent_state()
        .update(project_id, |state| {
            let pos = state.notes.iter().position(|n| {
                n.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|nid| nid.eq_ignore_ascii_case(id))
            })?;
            Some(state.notes.remove(pos))
        })
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("No note \"{id}\".")))?;

    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": "note_deleted", "projectId": project_id, "noteId": id }),
    )
    .await;
    Ok(ToolResponse::ok(
        json!({ "projectId": project_id, "deleted": removed }),
        format!("Deleted note {id}."),
    )
    .with_events(vec![event]))
}

async fn action_pin(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    pinned: bool,
) -> Result<ToolResponse, AgentError> {
    let id = require_id(input, if pinned { "pin" } else { "unpin" })?;
    let updated = svc
        .agent_state()
        .update(project_id, |state| {
            let note = state.notes.iter_mut().find(|n| {
                n.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|nid| nid.eq_ignore_ascii_case(id))
            })?;
            let now = Utc::now().to_rfc3339();
            if let Some(map) = note.as_object_mut() {
                map.insert("pinned".to_string(), json!(pinned));
                map.insert("always".to_string(), json!(pinned));
                map.insert("updatedAt".to_string(), json!(now));
            }
            Some(note.clone())
        })
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("No note \"{id}\".")))?;

    let event = emit_project_event(
        svc,
        project_id,
        json!({
            "type": if pinned { "note_pinned" } else { "note_unpinned" },
            "projectId": project_id,
            "note": updated,
        }),
    )
    .await;
    Ok(ToolResponse::ok(
        json!({ "projectId": project_id, "note": updated }),
        format!("{} note {id}.", if pinned { "Pinned" } else { "Unpinned" }),
    )
    .with_events(vec![event]))
}

/// The person: in the kino app (`desktop`, the native bridge's caller), or in the question kino
/// put up in the app their agent runs in (`asked`, sent by kino's own MCP server).
pub(crate) fn by_person(caller: &CallerContext) -> bool {
    matches!(caller.channel.as_str(), "desktop" | "asked")
}

/// What a person writes or answers in the app: after any of these somebody is there to ask.
const PERSON_SAYS: [&str; 12] = [
    "approve",
    "reject",
    "approve_plan",
    "approve-plan",
    "add",
    "reply",
    "resolve",
    "reopen",
    "always",
    "stopped",
    "pick",
    "verdict",
];

fn person_only(caller: &CallerContext, what: &str) -> Result<(), AgentError> {
    if by_person(caller) {
        Ok(())
    } else {
        Err(AgentError::InvalidInput(format!(
            "Only the person can {what} (in the kino app)."
        )))
    }
}

pub(crate) fn inbox_entry(kind: &str, text: String) -> Value {
    json!({
        "id": format!("inbox-{}", Utc::now().timestamp_millis()),
        "kind": kind,
        "text": text,
        "at": Utc::now().to_rfc3339(),
    })
}

fn find_note<'a>(notes: &'a mut [Value], id: &str) -> Option<&'a mut Value> {
    notes.iter_mut().find(|n| {
        n.get("id")
            .and_then(Value::as_str)
            .is_some_and(|nid| nid.eq_ignore_ascii_case(id))
    })
}

/// `reopen {id, text?}` (you): "not fixed yet", the note is new again and the agent hears it.
async fn action_reopen(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let id = require_id(input, "reopen")?;
    let text = input
        .get("text")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);
    let person = by_person(caller);
    let updated = svc
        .agent_state()
        .update(project_id, |state| {
            let note = find_note(&mut state.notes, id)?;
            let now = Utc::now().to_rfc3339();
            note["status"] = json!(NoteStatus::Open);
            note["updatedAt"] = json!(now);
            if let Some(ref words) = text
                && let Some(replies) = note.get_mut("replies").and_then(Value::as_array_mut)
            {
                replies.push(json!({ "author": "You", "text": words, "at": now }));
            }
            let note = note.clone();
            if person {
                let nid = note.get("id").and_then(Value::as_str).unwrap_or(id);
                let said = text
                    .as_deref()
                    .map(|t| format!(": {t}"))
                    .unwrap_or_default();
                let mut entry = inbox_entry("note", format!("{nid} not fixed yet{said}"));
                entry["noteId"] = json!(nid);
                state.inbox.push(entry);
                state.turn_break = Some(true);
            }
            Some(note)
        })
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("No note \"{id}\".")))?;
    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": "note_reopened", "projectId": project_id, "note": updated }),
    )
    .await;
    Ok(ToolResponse::ok(
        json!({ "projectId": project_id, "note": updated }),
        format!("{id} is new again."),
    )
    .with_events(vec![event]))
}

/// `always {id, on}` (you): the note holds for every later edit, or is a one-time note again.
async fn action_always(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    person_only(caller, "turn always on or off for a note")?;
    let id = require_id(input, "always")?;
    let on = input
        .get("on")
        .and_then(Value::as_bool)
        .ok_or_else(|| AgentError::InvalidInput("always needs on: true or false.".to_string()))?;
    let updated = svc
        .agent_state()
        .update(project_id, |state| {
            let note = find_note(&mut state.notes, id)?;
            note["always"] = json!(on);
            note["pinned"] = json!(on);
            note["updatedAt"] = json!(Utc::now().to_rfc3339());
            let note = note.clone();
            let nid = note.get("id").and_then(Value::as_str).unwrap_or(id);
            let words = note.get("text").and_then(Value::as_str).unwrap_or("");
            let said = if on {
                format!(
                    "{nid} \"{words}\" now holds for the whole video. Link layers to keep: notes {{action:\"keep\", id:\"{nid}\", layers:[\"L2\"]}}"
                )
            } else {
                format!("{nid} \"{words}\" no longer holds for the whole video")
            };
            state.inbox.push(inbox_entry("note", said));
            state.turn_break = Some(true);
            Some(note)
        })
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("No note \"{id}\".")))?;
    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": "note_always", "projectId": project_id, "note": updated }),
    )
    .await;
    Ok(ToolResponse::ok(
        json!({ "projectId": project_id, "note": updated }),
        if on {
            format!("{id} holds for the whole video.")
        } else {
            format!("{id} is a one-time note again.")
        },
    )
    .with_events(vec![event]))
}

/// Layer ids as the person reads them: "L2 Logo" with codes, the plain name without.
fn kept_names(
    ids: &[String],
    doc: &kino_schema::Document,
    codes: Option<&kino_store::AgentCodes>,
) -> String {
    ids.iter()
        .map(|id| {
            let name = doc
                .scenes
                .iter()
                .flat_map(|s| s.layers.iter())
                .find(|l| &l.id == id)
                .map(|l| l.name.as_str())
                .filter(|n| !n.is_empty());
            match codes {
                None => name.unwrap_or(id).to_string(),
                Some(codes) => {
                    let code = crate::refs::code_of(id, codes).unwrap_or(id);
                    match name {
                        Some(name) if name != code => format!("{code} {name}"),
                        _ => code.to_string(),
                    }
                }
            }
        })
        .collect::<Vec<_>>()
        .join(", ")
}

/// `keep {id, layers}` (agent): links layers to an always note; an agent edit that would remove
/// one is stopped (kept_layers_check) and waits in state.stopped for the person.
async fn action_keep(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    if by_person(caller) {
        return Err(AgentError::InvalidInput(
            "The agent links the layers an always note keeps.".to_string(),
        ));
    }
    let id = input
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| AgentError::InvalidInput("keep needs id (such as N2).".to_string()))?
        .to_ascii_uppercase();
    let raw: Vec<String> = match input.get("layers").or_else(|| input.get("layer")) {
        Some(Value::Array(items)) => items
            .iter()
            .filter_map(|v| match v {
                Value::String(s) => Some(s.clone()),
                Value::Number(n) => Some(n.to_string()),
                _ => None,
            })
            .filter(|s| !s.is_empty())
            .collect(),
        Some(Value::String(s)) if !s.is_empty() => vec![s.clone()],
        _ => Vec::new(),
    };
    if raw.is_empty() {
        return Err(AgentError::InvalidInput(
            "keep needs layers, such as notes {action:\"keep\", id:\"N2\", layers:[\"logo\"]}."
                .to_string(),
        ));
    }
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let state = svc.agent_state().read(project_id).await?;
    let codes = crate::refs::assign_codes(&state.codes, &entry.document, &Default::default());
    let resolver = crate::refs::RefResolver::new(&entry.document, &codes);
    let layer_ids = raw
        .iter()
        .map(|r| {
            resolver
                .resolve(r, crate::refs::RefKind::Layer)
                .map_err(|e| AgentError::InvalidInput(e.message))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let outcome = svc
        .agent_state()
        .update(project_id, |state| {
            let note = find_note(&mut state.notes, &id)?;
            if note.get("always").and_then(Value::as_bool) != Some(true) {
                return Some(Err(()));
            }
            let mut kept: Vec<String> = note
                .get("keep")
                .and_then(Value::as_array)
                .map(|l| {
                    l.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            for layer in &layer_ids {
                if !kept.contains(layer) {
                    kept.push(layer.clone());
                }
            }
            note["keep"] = json!(kept);
            note["updatedAt"] = json!(Utc::now().to_rfc3339());
            Some(Ok(note.clone()))
        })
        .await?;
    let note = match outcome {
        None => return Err(AgentError::NotFound(format!("No note \"{id}\"."))),
        Some(Err(())) => {
            return Err(AgentError::InvalidInput(format!(
                "{id} does not hold for the whole video: only the person turns \"always\" on."
            )));
        }
        Some(Ok(note)) => note,
    };
    let kept: Vec<String> = note["keep"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(ToString::to_string)
        .collect();
    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": "note_kept", "projectId": project_id, "note": note }),
    )
    .await;
    let nid = note["id"].as_str().unwrap_or(&id).to_string();
    Ok(ToolResponse::ok(
        json!({ "projectId": project_id, "note": note }),
        format!(
            "{nid} keeps {}",
            kept_names(&kept, &entry.document, Some(&codes))
        ),
    )
    .with_events(vec![event]))
}

/// Before an agent edit is saved: the layers it removes that an always note keeps. Answers the
/// refusal (code "kept", nothing saved) and records a stopped item the person answers in the app;
/// a dry run only refuses. The person's own edits are never stopped. `notes` are the state's
/// notes the edit already read.
#[allow(clippy::too_many_arguments)]
pub(crate) async fn kept_layers_check(
    svc: &AgentService,
    caller: &CallerContext,
    project_id: &str,
    notes: &[Value],
    before: &kino_schema::Document,
    after: &kino_schema::Document,
    codes: &kino_store::AgentCodes,
    dry_run: bool,
) -> Result<Option<ToolResponse>, AgentError> {
    if by_person(caller) || caller.person_approved() {
        return Ok(None);
    }
    let has = |doc: &kino_schema::Document, id: &str| {
        doc.scenes
            .iter()
            .any(|s| s.layers.iter().any(|l| l.id == id))
    };
    for note in notes {
        if note.get("always").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        let gone: Vec<String> = note
            .get("keep")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter(|id| !has(after, id) && has(before, id))
            .map(ToString::to_string)
            .collect();
        if gone.is_empty() {
            continue;
        }
        let note_id = note["id"].as_str().unwrap_or("").to_string();
        let note_text = note["text"].as_str().unwrap_or("").to_string();
        let names = kept_names(&gone, before, Some(codes));
        let mut stopped_id = None;
        let mut events = Vec::new();
        if !dry_run {
            let summary = format!("delete {}", kept_names(&gone, before, None));
            let agent = caller.agent_name.clone();
            let (item_id, left) = svc
                .agent_state()
                .update(project_id, |draft| {
                    let joined = gone.join(",");
                    let same = draft.stopped.iter().find(|e| {
                        e["noteId"] == note_id.as_str()
                            && e["layers"]
                                .as_array()
                                .map(|l| {
                                    l.iter()
                                        .filter_map(Value::as_str)
                                        .collect::<Vec<_>>()
                                        .join(",")
                                })
                                .as_deref()
                                == Some(joined.as_str())
                    });
                    if let Some(same) = same {
                        let sid = same["id"].as_str().unwrap_or("").to_string();
                        return (sid, draft.stopped.clone());
                    }
                    let sid = format!("S{}", draft.next_stopped.max(1));
                    let mut item = json!({
                        "id": sid, "noteId": note_id, "layers": gone, "summary": summary,
                        "at": Utc::now().to_rfc3339(),
                    });
                    if let Some(agent) = agent.as_deref().filter(|a| !a.is_empty()) {
                        item["agent"] = json!(agent);
                    }
                    draft.next_stopped = draft.next_stopped.max(1) + 1;
                    draft.stopped.push(item);
                    (sid, draft.stopped.clone())
                })
                .await?;
            events.push(
                emit_project_event(
                    svc,
                    project_id,
                    json!({ "type": "stopped", "projectId": project_id, "stopped": left }),
                )
                .await,
            );
            stopped_id = Some(item_id);
        }
        let asked = stopped_id
            .as_deref()
            .map(|sid| format!(" The person was asked ({sid}); keep working on other things, the answer arrives in your inbox."))
            .unwrap_or_default();
        let text = format!(
            "Not saved: {names} {} kept by {note_id} \"{note_text}\", which holds for the whole video.{asked}",
            if gone.len() == 1 { "is" } else { "are" }
        );
        let mut refused = ToolResponse::error("kept", text);
        refused.data["note"] = json!(note_id);
        refused.data["layers"] = json!(
            gone.iter()
                .map(|id| crate::refs::ref_name(id, codes))
                .collect::<Vec<_>>()
        );
        if let Some(sid) = stopped_id {
            refused.data["stopped"] = json!(sid);
        }
        refused.data["safeToRetry"] = json!(false);
        return Ok(Some(refused.with_events(events)));
    }
    Ok(None)
}

/// `stopped {id:"S1", answer:"keep"|"let"}` (you): answers an edit that was stopped because it
/// would remove what an always note keeps.
async fn action_stopped(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    person_only(caller, "answer a stopped edit")?;
    let id = require_id(input, "stopped")?.to_ascii_uppercase();
    let answer = input.get("answer").and_then(Value::as_str).unwrap_or("");
    let keep = match answer {
        "keep" => true,
        "let" => false,
        _ => {
            return Err(AgentError::InvalidInput(
                "answer is \"keep\" or \"let\".".to_string(),
            ));
        }
    };
    // The layers as the person reads them ("L2 Logo"), as the stopped item named them.
    let saved_codes = svc.agent_state().read(project_id).await?.codes;
    let named = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .map(|entry| {
            let codes =
                crate::refs::assign_codes(&saved_codes, &entry.document, &Default::default());
            (entry.document, codes)
        });
    let outcome = svc
        .agent_state()
        .update(project_id, |state| {
            let pos = state.stopped.iter().position(|e| {
                e.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|sid| sid.eq_ignore_ascii_case(&id))
            })?;
            let item = state.stopped.remove(pos);
            let layers: Vec<String> = item
                .get("layers")
                .and_then(Value::as_array)
                .map(|l| {
                    l.iter()
                        .filter_map(Value::as_str)
                        .map(ToString::to_string)
                        .collect()
                })
                .unwrap_or_default();
            let names = match (&named, layers.is_empty()) {
                (_, true) => "it".to_string(),
                (Some((doc, codes)), false) => kept_names(&layers, doc, Some(codes)),
                (None, false) => layers.join(", "),
            };
            if !keep
                && let Some(note_id) = item.get("noteId").and_then(Value::as_str)
                && let Some(note) = find_note(&mut state.notes, note_id)
                && let Some(kept) = note.get_mut("keep").and_then(Value::as_array_mut)
            {
                kept.retain(|l| l.as_str().is_none_or(|l| !layers.iter().any(|g| g == l)));
            }
            let said = if keep {
                format!("you asked to keep {names}: leave them")
            } else {
                format!("the person let you remove {names}: send the edit again")
            };
            state.inbox.push(inbox_entry("stopped", said));
            state.turn_break = Some(true);
            Some((item, state.stopped.clone()))
        })
        .await?;
    let Some((item, left)) = outcome else {
        return Err(AgentError::NotFound(format!("No stopped edit {id}.")));
    };
    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": "stopped", "projectId": project_id, "stopped": left }),
    )
    .await;
    let sid = item.get("id").and_then(Value::as_str).unwrap_or(&id);
    Ok(ToolResponse::ok(
        json!({ "projectId": project_id, "stopped": left }),
        format!("{sid} {}", if keep { "kept" } else { "let go" }),
    )
    .with_events(vec![event]))
}

/// `needs {items}` (agent): what the material cannot give, as questions with ready answers.
/// `needs {id, answer}` (you): "have", "option N", "drop" or "your call".
async fn action_needs(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let now = Utc::now().to_rfc3339();
    if let Some(answer) = input.get("answer").and_then(Value::as_str) {
        person_only(caller, "answer a material need")?;
        let id = require_id(input, "needs")?;
        let answered = svc
            .agent_state()
            .update(project_id, |state| {
                let need = crate::needs::answer_need(state, id, answer, &now)?;
                let mut entry = inbox_entry("needs", crate::needs::answer_words(&need));
                entry["needId"] = need.get("id").cloned().unwrap_or(Value::Null);
                state.inbox.push(entry);
                state.turn_break = Some(true);
                Ok::<Value, String>(need)
            })
            .await?
            .map_err(AgentError::InvalidInput)?;
        let event = emit_project_event(
            svc,
            project_id,
            json!({ "type": "need_answered", "projectId": project_id, "need": answered }),
        )
        .await;
        let text = crate::needs::answer_words(&answered);
        return Ok(
            ToolResponse::ok(json!({ "projectId": project_id, "need": answered }), text)
                .with_events(vec![event]),
        );
    }
    if input.get("id").is_some() && input.get("items").is_none() {
        return finish_need(svc, project_id, input, &now).await;
    }
    let Some(items) = input.get("items") else {
        let state = svc.agent_state().read(project_id).await?;
        let open = crate::needs::open_needs(&state);
        let lines: Vec<String> = open
            .iter()
            .map(|n| {
                format!(
                    "{} {} \"{}\"",
                    n.get("id").and_then(Value::as_str).unwrap_or("M?"),
                    n.get("status").and_then(Value::as_str).unwrap_or("open"),
                    n.get("ask").and_then(Value::as_str).unwrap_or("")
                )
            })
            .collect();
        // With nothing open and the final render still waiting for the check, the agent's plain
        // call is that check: it records what needs items:[] records.
        let mut recorded = false;
        if lines.is_empty()
            && caller.channel != "desktop"
            && let Ok(entry) = svc.store().get_project_readonly(project_id).await
            && let Some(entry) = entry
            && crate::needs::unchecked(svc, &entry.document, &state)
        {
            svc.agent_state()
                .update(project_id, |state| {
                    crate::needs::add_needs(state, Vec::new(), entry.revision, &now)
                })
                .await?
                .map_err(AgentError::InvalidInput)?;
            recorded = true;
        }
        let text = if recorded {
            "No open needs: recorded that the material is enough for this video.".to_string()
        } else if lines.is_empty() {
            "No open needs.".to_string()
        } else {
            lines.join("\n")
        };
        return Ok(ToolResponse::ok(
            json!({ "projectId": project_id, "needs": open }),
            text,
        ));
    };
    let parsed = crate::needs::parse_need_items(items).map_err(AgentError::InvalidInput)?;
    let rev = svc
        .store()
        .get_project(project_id)
        .await
        .ok()
        .flatten()
        .map(|p| p.revision)
        .unwrap_or(0);
    let added = svc
        .agent_state()
        .update(project_id, |state| {
            crate::needs::add_needs(state, parsed, rev, &now)
        })
        .await?
        .map_err(AgentError::InvalidInput)?;
    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": "needs", "projectId": project_id, "needs": added }),
    )
    .await;
    let text = if added.is_empty() {
        "The material is enough.".to_string()
    } else {
        let ids: Vec<&str> = added
            .iter()
            .filter_map(|n| n.get("id").and_then(Value::as_str))
            .collect();
        format!(
            "{} asked in the kino app; the answer arrives in your inbox.",
            ids.join(", ")
        )
    };
    Ok(
        ToolResponse::ok(json!({ "projectId": project_id, "needs": added }), text)
            .with_events(vec![event]),
    )
}

/// `needs {id, status:"made", layers}` or `{id, status:"sent", media|layers}`: marks a need done
/// with its fulfillment items. The receipt says how many are left.
async fn finish_need(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    now: &str,
) -> Result<ToolResponse, AgentError> {
    let id = require_id(input, "needs")?;
    let status = input.get("status").and_then(Value::as_str).unwrap_or("");
    let refs: Vec<String> = ["layers", "layer"]
        .iter()
        .filter_map(|key| input.get(*key))
        .flat_map(|value| match value {
            Value::Array(list) => list.clone(),
            other => vec![other.clone()],
        })
        .filter_map(|value| match value {
            Value::String(s) => Some(s),
            Value::Number(n) => Some(n.to_string()),
            _ => None,
        })
        .collect();
    let state = svc.agent_state().read(project_id).await?;
    let mut codes = state.codes.clone();
    let mut layers = Vec::new();
    if !refs.is_empty() {
        let entry = svc
            .store()
            .get_project_readonly(project_id)
            .await?
            .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
        codes = crate::refs::assign_codes(&state.codes, &entry.document, &Default::default());
        let resolver = crate::refs::RefResolver::new(&entry.document, &codes);
        layers = refs
            .iter()
            .filter_map(|r| resolver.resolve(r, crate::refs::RefKind::Layer).ok())
            .collect();
        if layers.is_empty() {
            return Err(AgentError::InvalidInput(format!(
                "None of {} is a layer of this project: layers names the layers that use it (names or codes).",
                refs.join(", ")
            )));
        }
    }
    let media = match input.get("media").filter(|v| !v.is_null()) {
        None => None,
        Some(value) => {
            let src = value
                .as_str()
                .map(ToString::to_string)
                .unwrap_or_else(|| value.to_string());
            let in_library = kino_store::parse_media_source(&src)
                .map(|source| source.id)
                .filter(|id| kino_store::is_valid_media_id(id))
                .is_some_and(|id| svc.media().media_path(&id).is_file());
            if !in_library {
                return Err(AgentError::InvalidInput(format!(
                    "media is the src project {{action:\"import\"}} returned (/api/media/...); {src} is not in kino's media library."
                )));
            }
            Some(src)
        }
    };
    let (need, left) = svc
        .agent_state()
        .update(project_id, |state| {
            let need = crate::needs::finish_need(state, id, status, layers, media, now)?;
            Ok::<_, AgentError>((need, crate::needs::open_needs(state)))
        })
        .await??;
    let how = if let Some(list) = need["layers"].as_array() {
        let names: Vec<String> = list
            .iter()
            .filter_map(Value::as_str)
            .map(|layer| crate::refs::ref_name(layer, &codes))
            .collect();
        format!(" ({})", names.join(", "))
    } else if let Some(src) = need["media"].as_str() {
        format!(" ({src})")
    } else {
        String::new()
    };
    let rest = if left.is_empty() {
        " · all needs done".to_string()
    } else {
        format!(
            " · {} not finished",
            crate::viewer::plural(left.len(), "need")
        )
    };
    let need_id = need["id"].as_str().unwrap_or(id);
    let text = format!("{need_id} {status}{how}{rest}");
    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": "need_done", "projectId": project_id, "need": need }),
    )
    .await;
    let mut answer = ToolResponse::ok(json!({ "projectId": project_id, "need": need }), text)
        .with_events(vec![event]);
    if let Some(next) = left.first() {
        answer = answer.with_next(crate::needs::need_next_call(next));
    }
    Ok(answer)
}

/// The person's pause ends with their own click, never with an agent's call.
async fn action_unhold(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    if !crate::approvals::asks_person(caller) {
        return action_hold(svc, input, false).await;
    }
    let mut refused = ToolResponse::error(
        "yours",
        "The person paused kino, and only their own click lets it go on.",
    )
    .with_next("Tell them in one line what waits. status, look and check work meanwhile.");
    refused.data["question"] = crate::signal::question(
        "kino is paused. Let the agent go on?",
        json!({ "action": "unhold" }),
        None,
        json!({ "hold": true }),
    );
    Ok(refused)
}

async fn action_hold(
    svc: &AgentService,
    input: &Value,
    on: bool,
) -> Result<ToolResponse, AgentError> {
    let note = input
        .get("note")
        .or_else(|| input.get("reason"))
        .or_else(|| input.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let (hold, released) = svc.dashboard_state().set_hold(on, note).await?;
    let event = json!({
        "type": if on { "hold_enabled" } else { "hold_released" },
        "hold": hold,
        "releasedProjects": released,
    });
    svc.emit_event(event.clone());
    Ok(ToolResponse::ok(
        json!({ "hold": hold, "releasedProjects": released }),
        if on {
            format!(
                "Agent writes held ({}).",
                if note.is_empty() { "no note" } else { note }
            )
        } else {
            "Agent write hold released.".to_string()
        },
    )
    .with_events(vec![event]))
}

async fn action_approval_decision(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    caller: &CallerContext,
    allow: bool,
) -> Result<ToolResponse, AgentError> {
    let id = require_id(input, if allow { "approve" } else { "reject" })?;
    // The button in the app. What a person said in the chat is recorded as that, with their words.
    if !by_person(caller) {
        return Err(AgentError::InvalidInput(format!(
            "approve and reject are the person's own buttons in the kino app. Record what they said in the chat: notes {{action:\"answer\", id:\"{id}\", words, read_as}}."
        )));
    }
    let note_str = input
        .get("note")
        .or_else(|| input.get("reason"))
        .or_else(|| input.get("text"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let always = input
        .get("always")
        .and_then(Value::as_bool)
        .unwrap_or(false);

    // First check dashboard approval queue (Q1, Q2, ...).
    if svc.dashboard_state().get_approval(id).is_some() {
        let answer = ApprovalAnswer {
            decision: if allow { "allow" } else { "deny" }.to_string(),
            always,
            note: note_str.to_string(),
            via: "dashboard".to_string(),
            words: note_str.to_string(),
        };
        let record = svc
            .dashboard_state()
            .answer_approval(id, answer, |entry| {
                crate::approvals::run_approved(svc, entry)
            })
            .await?;
        crate::approvals::tell_agent(svc, &record).await;
        let event = emit_project_event(
            svc,
            project_id,
            json!({
                "type": if allow { "approval_allowed" } else { "approval_denied" },
                "projectId": project_id,
                "approval": record,
            }),
        )
        .await;
        let text = match &record.result {
            Some(result) if result.is_error => {
                format!("Approved {id}, but it did not run: {}", result.text)
            }
            Some(ran) if allow => format!("Approved approval {id}. {}", ran.text),
            _ if allow => format!("Approved approval {id}."),
            _ => format!("Rejected approval {id}."),
        };
        return Ok(ToolResponse::ok(json!({ "approval": record }), text).with_events(vec![event]));
    }

    // Else a checkpoint stop (C1, or S1 of an older kino), answered as the app's card does.
    let state = svc.agent_state().read(project_id).await?;
    let find = |state: &kino_store::AgentState| {
        let named = |round: &&Value| {
            round["id"]
                .as_str()
                .is_some_and(|own| own.eq_ignore_ascii_case(id))
        };
        state.stops.iter().find(named).cloned()
    };
    let not_found = || AgentError::NotFound(format!("No approval or stop \"{id}\"."));
    find(&state).ok_or_else(not_found)?;
    let decision = match (allow, note_str.trim().is_empty()) {
        (false, _) => StopDecision::Reject,
        (true, true) => StopDecision::Approve,
        (true, false) => StopDecision::ApproveWithNotes,
    };
    crate::stops::answer_in_app(svc, project_id, id, decision, note_str, caller)
        .await
        .map_err(AgentError::InvalidInput)?;
    let state = svc.agent_state().read(project_id).await?;
    let updated_stop = find(&state).ok_or_else(not_found)?;
    let status_val = if allow { "approved" } else { "rejected" };

    let event = emit_project_event(
        svc,
        project_id,
        json!({
            "type": if allow { "stop_approved" } else { "stop_rejected" },
            "projectId": project_id,
            "stop": updated_stop,
        }),
    )
    .await;
    Ok(ToolResponse::ok(
        json!({ "projectId": project_id, "stop": updated_stop }),
        format!("Stop {id} {status_val}."),
    )
    .with_events(vec![event]))
}

async fn action_clear_stop(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let target = input
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let cleared = svc
        .agent_state()
        .update(project_id, |state| {
            crate::stops::clear_stops(state, target.as_deref())
        })
        .await?
        .map_err(AgentError::InvalidInput)?;

    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": "stop_cleared", "projectId": project_id, "id": target, "cleared": cleared }),
    )
    .await;
    Ok(ToolResponse::ok(
        json!({ "projectId": project_id, "cleared": cleared }),
        format!("Cleared {cleared} open stop(s)."),
    )
    .with_events(vec![event]))
}

async fn action_board(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    if let Some(board_val) = input.get("board").or_else(|| input.get("shots")) {
        let entry = svc
            .agent_state()
            .update(project_id, |state| {
                let item = json!({
                    "id": format!("B{}", state.boards.len() + 1),
                    "savedAt": Utc::now().to_rfc3339(),
                    "board": board_val,
                });
                state.boards.push(item.clone());
                if state.boards.len() > MAX_BOARDS {
                    let drop_n = state.boards.len() - MAX_BOARDS;
                    state.boards.drain(0..drop_n);
                }
                item
            })
            .await?;
        let event = emit_project_event(
            svc,
            project_id,
            json!({ "type": "board_updated", "projectId": project_id, "board": entry }),
        )
        .await;
        return Ok(ToolResponse::ok(
            json!({ "projectId": project_id, "board": entry }),
            "Saved storyboard snapshot.".to_string(),
        )
        .with_events(vec![event]));
    }

    let state = svc.agent_state().read(project_id).await?;
    let latest = state.boards.last().cloned();
    Ok(ToolResponse::ok(
        json!({
            "projectId": project_id,
            "count": state.boards.len(),
            "latest": latest,
            "boards": state.boards,
        }),
        format!("{} saved storyboard snapshot(s).", state.boards.len()),
    ))
}

async fn action_brief(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    use crate::brief_save::{Video, brief_data, brief_text, call_text, next_move, saved_text};
    // `length` sent beside fields is the fields line of that name.
    let mut input = input.clone();
    if (input["fields"].is_null() || input["fields"].is_object())
        && let Some(length) = input.as_object_mut().and_then(|o| o.remove("length"))
        && !length.is_null()
    {
        input["fields"]["length"] = length;
    }
    let input = &input;
    if let Some(refused) = crate::brief_save::unknown_keys(input) {
        return Ok(refusal_response(refused));
    }
    let saving = ["fields", "ask", "log", "no_playback"]
        .iter()
        .any(|key| input.get(*key).is_some_and(|value| !value.is_null()));
    // The video facts the next step reads: one read-only parse of the project.
    let entry = svc.store().get_project_readonly(project_id).await?;
    let doc = entry.as_ref().map(|entry| entry.document.as_ref());
    let settings = svc.dashboard_state().settings();
    let picture = crate::order::ProjectFiles { svc, project_id };
    let video = Video {
        doc,
        picture: &picture,
    };
    let answer = |state: &kino_store::AgentState| {
        let stop = doc.and_then(|doc| {
            crate::order::board_gate(state, &settings, caller, doc, doc.board.is_some())
                .map(|_| "board")
        });
        let (step, call) = next_move(state, &video, stop);
        let next = call.as_ref().map_or_else(|| step.clone(), call_text);
        let mut data = brief_data(state, &step);
        data["projectId"] = json!(project_id);
        (step, next, data)
    };
    if !saving {
        let mut state = svc.agent_state().read(project_id).await?;
        // A settled brief reads back with its deck: one dealt now is
        // saved in the call's one bookkeeping write (service.rs, DEALT_KEY).
        let dealt = match doc {
            Some(doc) => crate::deck_notes::deck_for(svc, project_id, doc, &state)
                .await
                .filter(|deck| deck.fresh)
                .map(|deck| deck.deck),
            None => None,
        };
        if let Some(deck) = &dealt {
            state.deck = Some(deck.clone());
        }
        let (step, next, mut data) = answer(&state);
        if let Some(deck) = dealt {
            data[crate::deck_notes::DEALT_KEY] = deck;
        }
        return Ok(ToolResponse::ok(data, brief_text(&state, &step)).with_next(next));
    }
    let client = caller.client.clone();
    let saved = svc
        .agent_state()
        .update(project_id, |state| {
            let changes = crate::brief::apply_brief_patch(state, input, client.as_deref(), doc)?;
            let (step, next, data) = answer(state);
            let text = saved_text(state, &changes, &step, &video);
            let origin = state.extra.get("origin").cloned();
            Ok::<_, crate::refusal::Refusal>((text, next, data, state.brief.clone(), origin))
        })
        .await?;
    let (text, next, mut data, brief, origin) = match saved {
        Ok(saved) => saved,
        Err(refused) => return Ok(refusal_response(refused)),
    };
    // The origin search for the about line (findOrigin): kept by the call's bookkeeping write.
    if let Some(found) =
        crate::origin::find_origin(svc, project_id, brief.as_ref(), origin.as_ref()).await
    {
        data[crate::origin::ORIGIN_KEY] = found;
    }
    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": "brief_updated", "projectId": project_id, "brief": brief }),
    )
    .await;
    Ok(ToolResponse::ok(data, text)
        .with_next(next)
        .with_events(vec![event]))
}

/// A refused brief save, with the original's code and details (closest, lines, example).
pub(crate) fn refusal_response(refused: crate::refusal::Refusal) -> ToolResponse {
    let mut response = ToolResponse::error(&refused.code, &refused.message);
    for (key, value) in refused.details {
        response.data[key] = value;
    }
    response
}

fn copy_extra_option_fields(round: &mut Value, raw_options: &[Value], keys: &[&str]) {
    if let Some(opts) = round.get_mut("options").and_then(Value::as_array_mut) {
        for (opt, raw) in opts.iter_mut().zip(raw_options.iter()) {
            if let (Some(dst), Some(src)) = (opt.as_object_mut(), raw.as_object()) {
                for key in keys {
                    if let Some(val) = src.get(*key) {
                        dst.insert((*key).to_string(), val.clone());
                    }
                }
            }
        }
    }
}

async fn action_tries(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    if input.get("pick").is_some()
        && input.get("options").is_none()
        && input.get("variants").is_none()
    {
        return Box::pin(action_pick(svc, project_id, input)).await;
    }

    // Ideas of the newest sheet (`look {mode:"variants", ideas}`), shown to the person as clips.
    let from_ideas;
    let input = if input["ideas"].is_array() {
        let entry = svc.store().get_project_readonly(project_id).await?;
        let seconds = entry
            .iter()
            .flat_map(|e| &e.document.scenes)
            .filter(|s| !s.is_component)
            .map(|s| s.duration)
            .fold(0.0, f64::max);
        let data_dir = &svc.config().data_dir;
        from_ideas = crate::idea_sheet::as_sketches(data_dir, project_id, seconds, input)?;
        &from_ideas
    } else {
        input
    };

    let no_explicit_choices = input.get("options").is_none()
        && input.get("variants").is_none()
        && input.get("pick").is_none()
        && input.get("reject").is_none()
        && input.get("answer").is_none();
    let kind = input.get("kind").and_then(Value::as_str);

    // Sound-first auditioning: 3 contrasting non-game audio direction options (energy arc,
    // song moves like dropout/tape-stop/muffle, and CLAP/editorial foley SFX palette).
    if no_explicit_choices && kind == Some("sound") {
        let entry = svc.store().get_project_readonly(project_id).await?;
        let doc = entry.as_ref().map(|e| e.document.as_ref());
        let state = svc.agent_state().read(project_id).await?;
        let rejections = crate::tries::read_taste_rejections(svc, &state);
        let (options, has_ops, dur, not_placed) =
            Box::pin(crate::footage_compose::synthesize_sound_auditions(
                svc,
                doc,
                &state,
                &rejections,
                input,
            ))
            .await?;
        let question = input
            .get("question")
            .or_else(|| input.get("prompt"))
            .or_else(|| input.get("title"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Which sound direction fits best?");
        let mut sound_input = json!({
            "kind": "sound",
            "question": question,
            "topic": input.get("topic").and_then(Value::as_str).unwrap_or("sound direction"),
            "options": options,
        });
        if has_ops {
            sound_input["from"] = json!(0.0);
            sound_input["to"] = json!(dur);
        }
        let prepared = if has_ops && doc.is_some() {
            Box::pin(crate::try_clips::prepare_round(
                svc,
                project_id,
                &sound_input,
            ))
            .await?
        } else {
            None
        };
        let extra_keys = [
            "musicArc",
            "songMoves",
            "sfxPalette",
            "resolvedSfx",
            "soundDirection",
            "soundDna",
        ];
        let mut round_res: Result<Value, AgentError> = Ok(Value::Null);
        svc.agent_state()
            .update(project_id, |st| {
                round_res = create_try_round(st, &sound_input);
                if let Ok(round) = &mut round_res {
                    copy_extra_option_fields(round, &options, &extra_keys);
                    if let Some(prepared) = &prepared {
                        crate::try_clips::mark_rendering(round, prepared);
                    }
                    let id = round["id"].clone();
                    if let Some(kept) = st
                        .extra
                        .get_mut("tries")
                        .and_then(Value::as_array_mut)
                        .and_then(|rounds| rounds.iter_mut().find(|r| r["id"] == id))
                    {
                        *kept = round.clone();
                    }
                }
            })
            .await?;
        let round = round_res?;
        let rendering = prepared.is_some();
        if let Some(prepared) = prepared {
            let id = round["id"].as_str().unwrap_or_default().to_string();
            crate::try_clips::spawn_render(svc, project_id.to_string(), id, prepared);
        }
        let event = emit_project_event(
            svc,
            project_id,
            json!({ "type": "try_created", "projectId": project_id, "round": round }),
        )
        .await;
        let id = round.get("id").and_then(Value::as_str).unwrap_or("?");
        let q = round.get("question").and_then(Value::as_str).unwrap_or("");
        let mut resp = ToolResponse::ok(
            json!({ "projectId": project_id, "round": round }),
            if rendering {
                format!(
                    "Created sound audition round {id}: {q} Its 3 contrasting audio directions render in the background; look {{mode:\"try\"}} inspects them.{not_placed}"
                )
            } else {
                format!(
                    "Created sound audition round {id}: {q} Pick A, B, or C to lock the music energy arc, song moves, and editorial SFX palette before animating.{not_placed}"
                )
            },
        )
        .with_events(vec![event]);
        if rendering {
            resp = resp.with_next("look {\"mode\":\"try\"}");
        }
        return Ok(resp);
    }

    let auto_sketch = no_explicit_choices
        && (input.get("auto").and_then(Value::as_bool) == Some(true) || kind == Some("sketch"));
    if auto_sketch {
        let entry = svc.store().get_project_readonly(project_id).await?;
        let doc = entry.as_ref().map(|e| e.document.as_ref());
        let project_name = doc.map(|d| d.name.as_str());
        let house = svc.house().others(project_id, project_name);
        let recent_decks = svc
            .agent_state()
            .recent_decks(project_id, crate::treatments::RECENT_HOUSE_RECALL_WINDOW)
            .await
            .unwrap_or_default();
        let state = svc.agent_state().read(project_id).await?;
        let rejections = crate::tries::read_taste_rejections(svc, &state);
        let (options, sketch_dur, not_placed) =
            Box::pin(crate::footage_compose::synthesize_executable_sketches(
                svc,
                doc,
                &state,
                &house,
                &recent_decks,
                &rejections,
                input,
            ))
            .await?;
        let question = input
            .get("question")
            .or_else(|| input.get("prompt"))
            .or_else(|| input.get("title"))
            .and_then(Value::as_str)
            .filter(|s| !s.trim().is_empty())
            .unwrap_or("Which 6s sketch direction fits best?");
        let sketch_input = json!({
            "kind": "sketch",
            "from": 0.0,
            "to": sketch_dur,
            "question": question,
            "topic": input.get("topic").and_then(Value::as_str).unwrap_or("sketch direction"),
            "options": options,
        });
        let prepared = if doc.is_some() {
            Box::pin(crate::try_clips::prepare_round(
                svc,
                project_id,
                &sketch_input,
            ))
            .await?
        } else {
            None
        };
        let extra_keys = [
            "grammar",
            "polarity",
            "worldBg",
            "narrativeForm",
            "openingDevice",
            "endingDevice",
            "transition",
            "reveal",
            "pacingCv",
            "directionDna",
        ];
        let mut round_res: Result<Value, AgentError> = Ok(Value::Null);
        svc.agent_state()
            .update(project_id, |st| {
                round_res = create_try_round(st, &sketch_input);
                if let Ok(round) = &mut round_res {
                    copy_extra_option_fields(round, &options, &extra_keys);
                    if let Some(prepared) = &prepared {
                        crate::try_clips::mark_rendering(round, prepared);
                    }
                    let id = round["id"].clone();
                    if let Some(kept) = st
                        .extra
                        .get_mut("tries")
                        .and_then(Value::as_array_mut)
                        .and_then(|rounds| rounds.iter_mut().find(|r| r["id"] == id))
                    {
                        *kept = round.clone();
                    }
                }
            })
            .await?;
        let round = round_res?;
        let mut missing_fonts = String::new();
        if let Some(prepared) = prepared {
            missing_fonts.clone_from(&prepared.missing_fonts);
            let id = round["id"].as_str().unwrap_or_default().to_string();
            crate::try_clips::spawn_render(svc, project_id.to_string(), id, prepared);
        }
        let event = emit_project_event(
            svc,
            project_id,
            json!({ "type": "try_created", "projectId": project_id, "round": round }),
        )
        .await;
        let id = round.get("id").and_then(Value::as_str).unwrap_or("?");
        let q = round.get("question").and_then(Value::as_str).unwrap_or("");
        return Ok(ToolResponse::ok(
            json!({ "projectId": project_id, "round": round }),
            format!(
                "Created 3 executable 6s sketches in round {id}: {q} Clips render in the background; inspect them with look {{mode:\"try\"}} before picking.{missing_fonts}{not_placed}"
            ),
        )
        .with_next("look {\"mode\":\"try\"}")
        .with_events(vec![event]));
    }

    if input.get("options").is_some() || input.get("variants").is_some() {
        // A try or sketch round: every option's ops are tried on a copy first, so a refused
        // option refuses the whole round and nothing is kept; the clips render in the background.
        let prepared = Box::pin(crate::try_clips::prepare_round(svc, project_id, input)).await?;
        let mut round_res: Result<Value, AgentError> = Ok(Value::Null);
        svc.agent_state()
            .update(project_id, |state| {
                round_res = create_try_round(state, input);
                if let (Ok(round), Some(prepared)) = (&mut round_res, &prepared) {
                    crate::try_clips::mark_rendering(round, prepared);
                    let id = round["id"].clone();
                    if let Some(kept) = state
                        .extra
                        .get_mut("tries")
                        .and_then(Value::as_array_mut)
                        .and_then(|rounds| rounds.iter_mut().find(|r| r["id"] == id))
                    {
                        *kept = round.clone();
                    }
                }
            })
            .await?;
        let round = round_res?;
        let rendering = prepared.is_some();
        let mut missing_fonts = String::new();
        if let Some(prepared) = prepared {
            missing_fonts.clone_from(&prepared.missing_fonts);
            let id = round["id"].as_str().unwrap_or_default().to_string();
            crate::try_clips::spawn_render(svc, project_id.to_string(), id, prepared);
        }
        let event = emit_project_event(
            svc,
            project_id,
            json!({ "type": "try_created", "projectId": project_id, "round": round }),
        )
        .await;
        let id = round.get("id").and_then(Value::as_str).unwrap_or("?");
        let q = round.get("question").and_then(Value::as_str).unwrap_or("");
        return Ok(ToolResponse::ok(
            json!({ "projectId": project_id, "round": round }),
            if rendering {
                format!(
                    "Created try round {id}: {q} Its clips render one after another; look {{mode:\"try\"}} shows them once ready.{missing_fonts}"
                )
            } else {
                format!("Created try round {id}: {q}")
            },
        )
        .with_events(vec![event]));
    }

    let state = svc.agent_state().read(project_id).await?;
    let rounds = list_tries(&state);
    let lines = summary_lines(&state);
    let text = if lines.is_empty() {
        "No try rounds yet.".to_string()
    } else {
        lines.join("\n")
    };
    Ok(ToolResponse::ok(
        json!({ "projectId": project_id, "tries": rounds }),
        text,
    ))
}

async fn action_pick(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let mut state = svc.agent_state().read(project_id).await?;
    let mut outcome = pick_try_option(svc, project_id, &mut state, input).await?;

    // If the picked option carries executable ops, apply them immediately to the project so
    // picking A/B/C commits the chosen sketch or sound audition in one step.
    let mut applied_rev: Option<u64> = None;
    let mut applied_count: usize = 0;
    if let Some(chosen) = outcome.get("chosen").and_then(Value::as_object) {
        if let Some(ops) = chosen
            .get("ops")
            .and_then(Value::as_array)
            .filter(|ops| !ops.is_empty())
            && let Some(entry) = svc.store().get_project_readonly(project_id).await?
        {
            let scene_id = outcome
                .pointer("/round/sceneId")
                .and_then(Value::as_str)
                .map(ToString::to_string)
                .or_else(|| entry.document.scenes.first().map(|s| s.id.clone()))
                .unwrap_or_else(|| "scene-1".to_string());
            let updated_doc = Box::pin(crate::try_clips::document_with(
                svc,
                &entry.document,
                &state,
                &scene_id,
                ops,
            ))
            .await
            .map_err(|why| {
                AgentError::InvalidInput(format!("picked option ops could not be applied: {why}"))
            })?;
            let saved = svc
                .store()
                .update_project(
                    project_id,
                    updated_doc,
                    entry.revision,
                    kino_store::UpdateProjectOptions::default(),
                )
                .await?;
            applied_rev = Some(saved.entry.revision);
            applied_count = ops.len();
        }
        if let Some(dna) = chosen.get("directionDna").filter(|v| v.is_object()) {
            state.extra.insert("directionDna".to_string(), dna.clone());
        }
        if let Some(sd) = chosen.get("soundDirection").filter(|v| v.is_object()) {
            state.extra.insert("soundDirection".to_string(), sd.clone());
        }
        if let Some(sound_dna) = chosen.get("soundDna").filter(|v| v.is_object()) {
            let mut dir = state
                .extra
                .get("directionDna")
                .and_then(|v| serde_json::from_value::<kino_schema::DirectionDna>(v.clone()).ok())
                .unwrap_or_default();
            if let Ok(parsed) = serde_json::from_value::<kino_schema::SoundDna>(sound_dna.clone()) {
                dir.sound = parsed;
                dir.style_vec = kino_schema::DnaStyleVector::from_direction_dna(&dir);
                if let Ok(val) = serde_json::to_value(dir.compact_for_state()) {
                    state.extra.insert("directionDna".to_string(), val);
                }
            }
        }
    }

    if let Some(rev) = applied_rev
        && let Some(obj) = outcome.as_object_mut()
    {
        obj.insert("applied".to_string(), json!(true));
        obj.insert("opsApplied".to_string(), json!(applied_count));
        obj.insert("rev".to_string(), json!(rev));
    }

    let tries_val = state.extra.get("tries").cloned();
    let direction_dna_val = state.extra.get("directionDna").cloned();
    let sound_dir_val = state.extra.get("soundDirection").cloned();
    let inbox_val = state.inbox.clone();
    svc.agent_state()
        .update(project_id, |st| {
            if let Some(t) = tries_val {
                st.extra.insert("tries".to_string(), t);
            }
            if let Some(d) = direction_dna_val {
                st.extra.insert("directionDna".to_string(), d);
            }
            if let Some(sd) = sound_dir_val {
                st.extra.insert("soundDirection".to_string(), sd);
            }
            st.inbox = inbox_val;
        })
        .await?;

    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": "try_picked", "projectId": project_id, "outcome": outcome }),
    )
    .await;
    let pick = outcome.get("pick").and_then(Value::as_str).unwrap_or("?");
    let msg = match applied_rev {
        Some(rev) => format!("Picked option {pick} and applied {applied_count} op(s) (rev {rev})."),
        None => format!("Picked option {pick}."),
    };
    Ok(
        ToolResponse::ok(json!({ "projectId": project_id, "outcome": outcome }), msg)
            .with_events(vec![event]),
    )
}

async fn action_judge(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let mut state = svc.agent_state().read(project_id).await?;
    let outcome = record_judge_pair(svc, project_id, &mut state, input).await?;
    let judgments = state.extra.get("judgments").cloned();
    svc.agent_state()
        .update(project_id, |st| {
            if let Some(j) = judgments {
                st.extra.insert("judgments".to_string(), j);
            }
        })
        .await?;

    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": "judge_recorded", "projectId": project_id, "outcome": outcome }),
    )
    .await;
    Ok(ToolResponse::ok(
        json!({ "projectId": project_id, "outcome": outcome }),
        "Recorded pairwise judgment.".to_string(),
    )
    .with_events(vec![event]))
}

async fn action_inbox(svc: &AgentService, project_id: &str) -> Result<ToolResponse, AgentError> {
    let state = svc.agent_state().read(project_id).await?;
    Ok(ToolResponse::ok(
        json!({
            "projectId": project_id,
            "count": state.inbox.len(),
            "inbox": state.inbox,
        }),
        format!("{} pending inbox item(s).", state.inbox.len()),
    ))
}

async fn action_ack(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let target_id = input
        .get("id")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(ToString::to_string);

    let cleared = svc
        .agent_state()
        .update(project_id, |state| {
            let before = state.inbox.len();
            if let Some(ref wanted) = target_id {
                state.inbox.retain(|item| {
                    item.get("id")
                        .and_then(Value::as_str)
                        .is_none_or(|id| !id.eq_ignore_ascii_case(wanted))
                });
            } else {
                state.inbox.clear();
            }
            before.saturating_sub(state.inbox.len())
        })
        .await?;

    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": "inbox_acked", "projectId": project_id, "cleared": cleared }),
    )
    .await;
    Ok(ToolResponse::ok(
        json!({ "projectId": project_id, "cleared": cleared }),
        format!("Acknowledged {cleared} inbox item(s)."),
    )
    .with_events(vec![event]))
}

async fn action_summary(svc: &AgentService, project_id: &str) -> Result<ToolResponse, AgentError> {
    let state = svc.agent_state().read(project_id).await?;
    let hold = svc.dashboard_state().hold();
    let approvals = svc.dashboard_state().approvals(Some(project_id));
    let pending_approvals = approvals.iter().filter(|a| a.status == "pending").count();
    let open_notes = state
        .notes
        .iter()
        .filter(|n| crate::note::is_unread(n))
        .count();
    let pinned_notes = state
        .notes
        .iter()
        .filter(|n| n.get("pinned").and_then(Value::as_bool) == Some(true))
        .count();
    let open_stops = state
        .stops
        .iter()
        .filter(|round| crate::stops::is_unanswered(round))
        .count();
    let open_tries = list_tries(&state)
        .iter()
        .filter(|t| t.get("status").and_then(Value::as_str) == Some("waiting"))
        .count();
    let reactions = summarize_reactions(&state, true);

    let text = format!(
        "Notes summary ({project_id}): {open_notes} open ({pinned_notes} pinned), {open_stops} stop(s), hold={}, {pending_approvals} pending approval(s), {open_tries} waiting try round(s), {} inbox item(s), {} unread reaction(s).",
        hold.on,
        state.inbox.len(),
        reactions.unread
    );
    Ok(ToolResponse::ok(
        json!({
            "projectId": project_id,
            "openNotes": open_notes,
            "pinnedNotes": pinned_notes,
            "openStops": open_stops,
            "hold": hold,
            "pendingApprovals": pending_approvals,
            "openTries": open_tries,
            "inboxCount": state.inbox.len(),
            "reactions": reactions,
        }),
        text,
    ))
}

async fn action_reactions(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;

    let stats = svc
        .agent_state()
        .update(project_id, |state| {
            record_reactions(state, input, &entry.document, entry.revision)
        })
        .await?;
    let event = emit_project_event(
        svc,
        project_id,
        json!({ "type": "reactions_recorded", "projectId": project_id, "stats": stats }),
    )
    .await;
    Ok(ToolResponse::ok(
        json!({ "projectId": project_id, "stats": stats }),
        format!("Recorded reactions: {stats}"),
    )
    .with_events(vec![event]))
}

/// The first `limit` characters of `text`.
fn chars_upto(text: &str, limit: usize) -> String {
    text.chars().take(limit).collect()
}

/// The plan's steps from `steps` (strings or {text, done}; one string is split on newlines,
/// commas and semicolons) or, with only `done`, the saved steps (the original's notesSetPlan).
fn plan_steps(saved: &[Value], input: &Value) -> Result<Vec<Value>, AgentError> {
    let bad = |message: &str| Err(AgentError::InvalidInput(message.to_string()));
    let steps_given = input.get("steps").is_some_and(|steps| !steps.is_null());
    // step:"brief" (plan_done {step}) is the one saved step whose text holds that word; step:2 is done:[2].
    let done = match input.get("done").filter(|done| !done.is_null()) {
        Some(done) => Some(done.clone()),
        None if steps_given => None,
        None => match input.get("step") {
            Some(Value::String(word)) => {
                let word = word.trim().to_lowercase();
                let found: Vec<usize> = saved
                    .iter()
                    .enumerate()
                    .filter(|(_, step)| {
                        step["text"]
                            .as_str()
                            .is_some_and(|text| text.to_lowercase().contains(&word))
                    })
                    .map(|(index, _)| index + 1)
                    .collect();
                if found.len() != 1 {
                    let why = if found.is_empty() {
                        "is not a step of the plan"
                    } else {
                        "matches several steps"
                    };
                    return Err(AgentError::InvalidInput(format!(
                        "step \"{}\" {why}: tick one by number, notes {{action:\"set_plan\", done:[1]}}.",
                        input["step"].as_str().unwrap_or("")
                    )));
                }
                Some(json!(found))
            }
            Some(step) if step.is_number() => Some(json!([step])),
            _ => None,
        },
    };
    let marked: Option<Vec<Value>> = done.map(|done| match done {
        Value::Array(list) => list,
        one => vec![one],
    });
    let numbers = |count: usize| -> Result<Vec<usize>, AgentError> {
        let list = marked.as_deref().unwrap_or_default();
        list.iter()
            .map(|number| {
                number
                    .as_u64()
                    .map(|n| n as usize)
                    .filter(|n| (1..=count).contains(n))
                    .ok_or_else(|| {
                        AgentError::InvalidInput(format!(
                            "done lists step numbers from 1 to {count}, such as notes {{action:\"set_plan\", done:[1]}}."
                        ))
                    })
            })
            .collect()
    };
    if marked.is_some() && !steps_given {
        if saved.is_empty() {
            return bad(
                "There is no plan yet: send notes {action:\"set_plan\", steps:[\"Build the scene\", \"Check\", \"Render\"]} first.",
            );
        }
        let ticked = numbers(saved.len())?;
        return Ok(saved
            .iter()
            .enumerate()
            .map(|(index, step)| {
                json!({
                    "text": step["text"],
                    "done": step["done"] == true || ticked.contains(&(index + 1)),
                })
            })
            .collect());
    }
    // "build, check, render" is a list of three steps.
    let given: Vec<Value> = match input.get("steps") {
        Some(Value::Array(list)) => list.clone(),
        Some(Value::String(text)) => text
            .split(['\n', ',', ';'])
            .map(str::trim)
            .filter(|step| !step.is_empty())
            .map(|step| json!(step))
            .collect(),
        _ => Vec::new(),
    };
    if given.is_empty() || given.len() > 12 {
        return bad(
            "steps lists 1 to 12 steps: strings, or {text, done}, such as notes {action:\"set_plan\", steps:[\"Build the scene\", \"Check\", \"Render\"]}.",
        );
    }
    let mut plan: Vec<Value> = given
        .iter()
        .map(|step| match step {
            Value::String(text) => json!({ "text": chars_upto(text, 120), "done": false }),
            other => {
                let text = match &other["text"] {
                    Value::Null => String::new(),
                    Value::String(text) => text.clone(),
                    value => value.to_string(),
                };
                json!({ "text": chars_upto(&text, 120), "done": other["done"] == true })
            }
        })
        .collect();
    if plan.iter().any(|step| step["text"] == "") {
        return bad("Every step needs text.");
    }
    if marked.is_some() {
        for number in numbers(plan.len())? {
            plan[number - 1]["done"] = json!(true);
        }
    }
    Ok(plan)
}

async fn action_set_plan(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let steps_given = input.get("steps").is_some_and(|steps| !steps.is_null());
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let settings = svc.dashboard_state().settings();
    let doc = &entry.document;

    let outcome = svc
        .agent_state()
        .update(project_id, |state| {
            let plan = plan_steps(&state.plan.steps, input)?;
            let gate = crate::order::plan_gate(state, &settings, caller, doc);
            let marks_done = plan.iter().any(|step| step["done"] == true);
            if let Some(step) = gate.as_ref()
                && marks_done
            {
                return Ok::<_, AgentError>(Err((
                    step.clone(),
                    crate::brief_save::call_text(&json!({
                        "tool": step.tool,
                        "input": step.input,
                    })),
                )));
            }
            let board_passed = crate::stops::parse_stops(state).iter().any(|round| {
                round.kind == crate::stops::StopKind::Board && round.status.is_passing()
            });
            if steps_given
                && !crate::order::by_person(caller)
                && crate::order::board_stop_applies(state, &settings, doc)
                && !board_passed
            {
                // A fresh plan draft from the agent always waits for the person's OK.
                state.plan.approved_at = None;
            }
            let awaiting_approval = gate.is_some()
                || (!crate::order::by_person(caller)
                    && crate::order::board_stop_applies(state, &settings, doc)
                    && !crate::order::plan_approved(state));
            state.plan.steps = plan.clone();
            state.plan.updated_at = Some(Utc::now().to_rfc3339());
            let approved_at = state.plan.approved_at.clone();
            Ok(Ok((plan, awaiting_approval, approved_at)))
        })
        .await??;

    let (plan, awaiting_approval, approved_at) = match outcome {
        Ok(saved) => saved,
        Err((step, next_call)) => {
            let mut response = ToolResponse::error(
                "plan_needed",
                format!(
                    "No plan steps were ticked off: this video waits for the person to approve the draft plan first. Next: {}.",
                    step.step
                ),
            )
            .with_next(next_call);
            response.data["nextCall"] = json!({ "tool": step.tool, "input": step.input });
            return Ok(response);
        }
    };

    let finished = plan.iter().filter(|step| step["done"] == true).count();
    let now = plan
        .iter()
        .find(|step| step["done"] != true)
        .map(|step| format!(" \u{b7} now: {}", step["text"].as_str().unwrap_or("")))
        .unwrap_or_default();
    let event = emit_project_event(
        svc,
        project_id,
        json!({
            "type": "plan_updated",
            "projectId": project_id,
            "plan": plan,
            "approvedAt": approved_at,
        }),
    )
    .await;
    let message = if awaiting_approval && finished == 0 {
        format!(
            "plan draft saved: 0/{} awaiting approval. Ask the person to OK the plan in kino or save the storyboard and ask notes {{action:\"checkpoint\", id:\"board\"}} before ticking steps done or building.{now}",
            plan.len()
        )
    } else {
        format!("plan saved: {finished}/{} done{now}", plan.len())
    };
    Ok(ToolResponse::ok(
        json!({
            "projectId": project_id,
            "plan": plan,
            "approvedAt": approved_at,
            "awaitingApproval": awaiting_approval,
        }),
        message,
    )
    .with_events(vec![event]))
}

async fn action_approve_plan(
    svc: &AgentService,
    project_id: &str,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    if !crate::order::by_person(caller) {
        return Ok(ToolResponse::error(
            "person_only",
            "Only the person can approve the draft plan (either in kino or by passing the board stop).",
        ));
    }
    let (plan, approved_at) = svc
        .agent_state()
        .update(project_id, |state| {
            let now = Utc::now().to_rfc3339();
            state.plan.approved_at = Some(now.clone());
            (state.plan.steps.clone(), now)
        })
        .await?;
    let event = emit_project_event(
        svc,
        project_id,
        json!({
            "type": "plan_updated",
            "projectId": project_id,
            "plan": plan,
            "approvedAt": approved_at,
        }),
    )
    .await;
    Ok(ToolResponse::ok(
        json!({
            "projectId": project_id,
            "plan": plan,
            "approvedAt": approved_at,
            "awaitingApproval": false,
        }),
        "plan approved: ready to execute steps.",
    )
    .with_events(vec![event]))
}

/// `withdraw {id}`: the agent takes back a question it asked (notes ask) while it waits.
async fn action_withdraw(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let id = input["id"]
        .as_str()
        .map(|id| id.trim().to_uppercase())
        .unwrap_or_default();
    if id.is_empty() {
        return Err(AgentError::InvalidInput(
            "withdraw needs id, the question to take back: notes {action:\"withdraw\", id:\"T3\"}."
                .to_string(),
        ));
    }
    let made = svc
        .agent_state()
        .update(project_id, |state| {
            crate::tries::withdraw_question(state, &id)
        })
        .await?;
    let next = match made {
        Ok(next) => next,
        Err((code, words)) => return Ok(ToolResponse::error(code, words)),
    };
    let then = next.as_ref().map_or_else(
        || " No question waits in the app now.".to_string(),
        |next| format!(" {next} is now first in the app."),
    );
    let mut data = json!({ "id": id, "status": "withdrawn" });
    if let Some(next) = &next {
        data["next"] = json!(next);
    }
    let event = json!({ "type": "question_withdrawn", "projectId": project_id, "id": id });
    svc.emit_event(event.clone());
    Ok(ToolResponse::ok(
        data,
        format!("{id} withdrawn: the app no longer shows it, and a wait on it returns.{then}"),
    )
    .with_events(vec![event]))
}

/// `helper` and `release` (the original's notesCrew). This app starts no helper agents, so a
/// helper is refused as the original refuses without a crew; release frees the parts of this
/// project the caller holds.
fn action_crew(
    svc: &AgentService,
    project_id: &str,
    _input: &Value,
    caller: &CallerContext,
    action: &str,
) -> Result<ToolResponse, AgentError> {
    let helper = action == "helper";
    if by_person(caller) {
        return Err(AgentError::InvalidInput(
            if helper {
                "You start agents on the dashboard's crew screen."
            } else {
                "You free a held part on the dashboard's crew screen."
            }
            .to_string(),
        ));
    }
    if helper {
        return Ok(ToolResponse::error(
            "unavailable",
            "This kino has no crew: agents cannot be started from here.",
        ));
    }
    // The holder an edit claims parts as (edit.rs).
    let holder = caller
        .agent_name
        .as_deref()
        .or(caller.agent_id.as_deref())
        .unwrap_or("Agent");
    let freed = svc.crew().release_locks(holder, Some(project_id));
    let text = if freed.is_empty() {
        "You hold no part of this project.".to_string()
    } else {
        format!("released {}", freed.join(", "))
    };
    Ok(ToolResponse::ok(json!({ "released": freed }), text))
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;

    /// `clear_stop` and the summary see the stop that waits for the person, and nothing clears
    /// it: else an agent could pass the gate that stop holds.
    #[tokio::test]
    async fn clear_stop_closes_an_old_open_stop_and_never_one_that_waits() {
        let dir = std::env::temp_dir().join(format!("kino-clear-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(crate::ServiceConfig::new(&dir)).expect("open");
        svc.agent_state()
            .update("p1", |state| {
                state.stops = vec![
                    json!({ "id": "S1", "kind": "checkpoint", "status": "open" }),
                    json!({ "id": "C1", "kind": "rough", "status": "waiting", "question": "",
                        "askedAt": "", "rev": 1, "shown": ["S1"] }),
                ];
            })
            .await
            .expect("stops");
        let agent = CallerContext::for_channel("mcp");
        let summary = handle_notes(
            &svc,
            &json!({ "project": "p1", "action": "summary" }),
            &agent,
        )
        .await
        .expect("summary");
        assert_eq!(summary.data["openStops"], 2);
        let clear = json!({ "project": "p1", "action": "clear_stop", "id": "C1" });
        let refused = handle_notes(&svc, &clear, &agent).await.expect_err("waits");
        assert!(
            refused.to_string().contains("Approve with note or Redo"),
            "{refused}"
        );
        // With no id it still closes the stop an older kino left, and the waiting one stays.
        let all = json!({ "project": "p1", "action": "clear_stop" });
        let cleared = handle_notes(&svc, &all, &agent).await.expect("clear");
        assert_eq!(cleared.data["cleared"], 1);
        let state = svc.agent_state().read("p1").await.expect("state");
        assert_eq!(state.stops[0]["status"], "cleared");
        assert_eq!(state.stops[1]["status"], "waiting");
        // Nothing left that clears: the answer says who the waiting one is for.
        assert!(handle_notes(&svc, &all, &agent).await.is_err());
        let _ = std::fs::remove_dir_all(dir);
    }
}
