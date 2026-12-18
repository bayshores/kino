//! Try rounds, sketch comparisons, pairwise judging, picks, and taste-log recording.
//!
//! Stores lettered (`A`/`B`/`C`/`D`) comparison rounds in `AgentState.extra["tries"]`
//! (capped at `ROUNDS_KEPT = 12`) and persists durable preference choices to
//! `AgentService::taste_log()` (`taste/choices.jsonl`).

use std::collections::HashSet;

use chrono::Utc;
use kino_store::AgentState;
use serde_json::{Value, json};

use crate::AgentService;
use crate::types::AgentError;

/// Option letters assigned to try / sketch / question variants.
pub const TRY_LETTERS: [&str; 4] = ["A", "B", "C", "D"];
/// Non-letter answers accepted for try rounds.
pub const TRY_ANSWERS: [&str; 2] = ["none", "skip"];
/// Non-letter answers accepted for question rounds.
pub const QUESTION_ANSWERS: [&str; 2] = ["other", "yours"];
/// Maximum completed or active try rounds kept in per-project agent state.
pub const ROUNDS_KEPT: usize = 12;
/// Maximum open question rounds waiting on the person at once.
pub const QUESTIONS_WAITING_MOST: usize = 5;

const MAX_QUESTION_LEN: usize = 160;
const MAX_NAME_LEN: usize = 60;
const MAX_DETAIL_LEN: usize = 160;
const MAX_NOTE_LEN: usize = 500;

fn clean_words(raw: &str, max_len: usize) -> String {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    collapsed.chars().take(max_len).collect()
}

/// Return all persisted try and question rounds for the project.
pub fn list_tries(state: &AgentState) -> Vec<Value> {
    state
        .extra
        .get("tries")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Return persisted pairwise judge verdicts for the project.
pub fn list_judgments(state: &AgentState) -> Vec<Value> {
    state
        .extra
        .get("judgments")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

/// Create a new lettered A/B/C/D try, sketch, or question round in `state`.
pub fn create_try_round(state: &mut AgentState, input: &Value) -> Result<Value, AgentError> {
    let question = input
        .get("question")
        .or_else(|| input.get("prompt"))
        .or_else(|| input.get("title"))
        .and_then(Value::as_str)
        .map(|s| clean_words(s, MAX_QUESTION_LEN))
        .unwrap_or_default();
    if question.is_empty() {
        return Err(AgentError::InvalidInput(
            "tries requires a plain-language question (for example: \"Which cut into shot 2?\")."
                .to_string(),
        ));
    }

    let raw_options = input
        .get("options")
        .or_else(|| input.get("variants"))
        .and_then(Value::as_array)
        .ok_or_else(|| {
            AgentError::InvalidInput(
                "tries requires options with 2 to 4 choices (A through D).".to_string(),
            )
        })?;
    if raw_options.len() < 2 || raw_options.len() > TRY_LETTERS.len() {
        return Err(AgentError::InvalidInput(format!(
            "options must contain 2 to {} choices, got {}.",
            TRY_LETTERS.len(),
            raw_options.len()
        )));
    }

    let mut seen_names = HashSet::new();
    let mut options = Vec::with_capacity(raw_options.len());
    for (idx, item) in raw_options.iter().enumerate() {
        let letter = TRY_LETTERS[idx];
        let (name, detail, ops, clip, treatment) = if let Some(plain) = item.as_str() {
            (
                clean_words(plain, MAX_NAME_LEN),
                String::new(),
                None,
                None,
                None,
            )
        } else if let Some(obj) = item.as_object() {
            let name = obj
                .get("name")
                .or_else(|| obj.get("label"))
                .and_then(Value::as_str)
                .map(|s| clean_words(s, MAX_NAME_LEN))
                .unwrap_or_else(|| format!("Option {letter}"));
            let detail = obj
                .get("detail")
                .or_else(|| obj.get("note"))
                .and_then(Value::as_str)
                .map(|s| clean_words(s, MAX_DETAIL_LEN))
                .unwrap_or_default();
            let ops = obj.get("ops").cloned();
            let clip = obj.get("clip").cloned();
            let treatment = obj.get("treatment").cloned();
            (name, detail, ops, clip, treatment)
        } else {
            return Err(AgentError::InvalidInput(format!(
                "options[{idx}] must be a string or an object with a name."
            )));
        };

        if name.is_empty() {
            return Err(AgentError::InvalidInput(format!(
                "options[{idx}] needs a non-empty name."
            )));
        }
        let lower = name.to_ascii_lowercase();
        if !seen_names.insert(lower) {
            return Err(AgentError::InvalidInput(format!(
                "Each option needs a distinct name (duplicate \"{name}\")."
            )));
        }

        let mut opt = json!({
            "letter": letter,
            "name": name,
        });
        if let Some(map) = opt.as_object_mut() {
            if !detail.is_empty() {
                map.insert("detail".to_string(), json!(detail));
            }
            if let Some(ops_val) = ops {
                map.insert("ops".to_string(), ops_val);
            }
            if let Some(clip_val) = clip {
                map.insert("clip".to_string(), clip_val);
            }
            if let Some(treat_val) = treatment {
                map.insert("treatment".to_string(), treat_val);
            }
        }
        options.push(opt);
    }

    let recommend = input
        .get("recommend")
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty());
    if let Some(ref rec) = recommend {
        let valid = options
            .iter()
            .any(|o| o.get("letter").and_then(Value::as_str) == Some(rec.as_str()));
        if !valid {
            return Err(AgentError::InvalidInput(format!(
                "recommend \"{rec}\" must match one of the option letters."
            )));
        }
    }

    let kind = input
        .get("kind")
        .and_then(Value::as_str)
        .unwrap_or_else(|| {
            if input.get("from").is_some() && input.get("to").is_some() {
                "sketch"
            } else if options.iter().any(|o| o.get("ops").is_some()) {
                "try"
            } else {
                "question"
            }
        });

    let mut rounds = list_tries(state);
    if kind == "question" {
        let waiting = rounds
            .iter()
            .filter(|r| {
                r.get("kind").and_then(Value::as_str) == Some("question")
                    && r.get("status").and_then(Value::as_str) == Some("waiting")
            })
            .count();
        if waiting >= QUESTIONS_WAITING_MOST {
            return Err(AgentError::InvalidInput(format!(
                "At most {QUESTIONS_WAITING_MOST} questions may wait at once; resolve or pick one first."
            )));
        }
    }

    let next_num = state
        .extra
        .get("nextTry")
        .and_then(Value::as_u64)
        .unwrap_or(1);
    let id = format!("T{next_num}");
    let topic = input
        .get("topic")
        .and_then(Value::as_str)
        .map(|s| clean_words(s, 40))
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| question.trim_end_matches('?').chars().take(30).collect());

    let mut round = json!({
        "id": id,
        "kind": kind,
        "status": "waiting",
        "question": question,
        "topic": topic,
        "options": options,
        "createdAt": Utc::now().to_rfc3339(),
    });
    if let Some(map) = round.as_object_mut() {
        if let Some(rec) = recommend {
            map.insert("recommend".to_string(), json!(rec));
        }
        if let Some(at) = input
            .get("at")
            .or_else(|| input.get("time"))
            .and_then(Value::as_f64)
        {
            map.insert("at".to_string(), json!(at));
        }
        if let Some(from) = input.get("from").and_then(Value::as_f64) {
            map.insert("from".to_string(), json!(from));
        }
        if let Some(to) = input.get("to").and_then(Value::as_f64) {
            map.insert("to".to_string(), json!(to));
        }
        if let Some(scene) = input.get("scene").and_then(Value::as_str) {
            map.insert("scene".to_string(), json!(scene));
        }
        if let Some(context) = input.get("context").and_then(Value::as_str) {
            map.insert("context".to_string(), json!(clean_words(context, 240)));
        }
    }

    rounds.push(round.clone());
    if rounds.len() > ROUNDS_KEPT {
        let drop_n = rounds.len() - ROUNDS_KEPT;
        rounds.drain(0..drop_n);
    }
    state
        .extra
        .insert("tries".to_string(), Value::Array(rounds));
    state
        .extra
        .insert("nextTry".to_string(), json!(next_num + 1));

    if let Some(later) = input.get("later").and_then(Value::as_array) {
        let trimmed: Vec<Value> = later
            .iter()
            .filter_map(Value::as_str)
            .map(|s| json!(clean_words(s, 80)))
            .take(8)
            .collect();
        state
            .extra
            .insert("tryLater".to_string(), Value::Array(trimmed));
    }

    Ok(round)
}

/// Pick a winner (`A`..`D`, `none`, `skip`, `other`, `yours`) on an existing try round
/// and record the durable preference in `svc.taste_log()`.
pub async fn pick_try_option(
    svc: &AgentService,
    project_id: &str,
    state: &mut AgentState,
    input: &Value,
) -> Result<Value, AgentError> {
    let mut rounds = list_tries(state);
    if rounds.is_empty() {
        return Err(AgentError::NotFound(
            "No try rounds exist in this project yet.".to_string(),
        ));
    }

    let req_id = input
        .get("id")
        .or_else(|| input.get("roundId"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty());

    let idx = if let Some(target) = req_id {
        rounds
            .iter()
            .position(|r| {
                r.get("id")
                    .and_then(Value::as_str)
                    .is_some_and(|id| id.eq_ignore_ascii_case(target))
            })
            .ok_or_else(|| AgentError::NotFound(format!("No try round \"{target}\".")))?
    } else {
        rounds
            .iter()
            .rposition(|r| r.get("status").and_then(Value::as_str) == Some("waiting"))
            .unwrap_or(rounds.len() - 1)
    };

    let raw_pick = input
        .get("pick")
        .or_else(|| input.get("choice"))
        .or_else(|| input.get("winner"))
        .or_else(|| input.get("letter"))
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            AgentError::InvalidInput(
                "pick requires a choice letter (A, B, C, D) or none, skip, other, or yours."
                    .to_string(),
            )
        })?;

    let lower = raw_pick.to_ascii_lowercase();
    let upper = raw_pick.to_ascii_uppercase();
    let words = input
        .get("words")
        .or_else(|| input.get("note"))
        .or_else(|| input.get("reason"))
        .and_then(Value::as_str)
        .map(|s| clean_words(s, MAX_NOTE_LEN))
        .unwrap_or_default();

    let (pick_norm, status, chosen_option) = if TRY_ANSWERS.contains(&lower.as_str()) {
        (lower.clone(), lower.clone(), None)
    } else if QUESTION_ANSWERS.contains(&lower.as_str()) {
        if lower == "other" && words.is_empty() {
            return Err(AgentError::InvalidInput(
                "pick \"other\" requires words or a note explaining the choice.".to_string(),
            ));
        }
        let st = if lower == "other" {
            "answered"
        } else {
            "yours"
        };
        (lower.clone(), st.to_string(), None)
    } else {
        let opt = rounds[idx]
            .get("options")
            .and_then(Value::as_array)
            .and_then(|opts| {
                opts.iter().find(|o| {
                    o.get("letter").and_then(Value::as_str) == Some(upper.as_str())
                        || o.get("name")
                            .and_then(Value::as_str)
                            .is_some_and(|n| n.eq_ignore_ascii_case(raw_pick))
                })
            })
            .cloned()
            .ok_or_else(|| {
                AgentError::InvalidInput(format!(
                    "\"{raw_pick}\" does not match any option in round {}.",
                    rounds[idx].get("id").and_then(Value::as_str).unwrap_or("?")
                ))
            })?;
        let letter = opt
            .get("letter")
            .and_then(Value::as_str)
            .unwrap_or(&upper)
            .to_string();
        (letter, "picked".to_string(), Some(opt))
    };

    let now_iso = Utc::now().to_rfc3339();
    if let Some(map) = rounds[idx].as_object_mut() {
        map.insert("status".to_string(), json!(status));
        map.insert("pick".to_string(), json!(pick_norm));
        map.insert("pickedAt".to_string(), json!(now_iso));
        if !words.is_empty() {
            map.insert("words".to_string(), json!(words));
        }
    }
    let updated_round = rounds[idx].clone();
    state
        .extra
        .insert("tries".to_string(), Value::Array(rounds));

    // Record durable taste-log entry when the answer expresses a preference.
    let mut taste_recorded = false;
    if pick_norm != "skip" && pick_norm != "yours" {
        let taste_entry = json!({
            "at": now_iso,
            "kind": "try_pick",
            "projectId": project_id,
            "roundId": updated_round.get("id").cloned().unwrap_or(Value::Null),
            "topic": updated_round.get("topic").cloned().unwrap_or(Value::Null),
            "question": updated_round.get("question").cloned().unwrap_or(Value::Null),
            "pick": pick_norm,
            "pickedName": chosen_option.as_ref().and_then(|o| o.get("name")).cloned().unwrap_or(Value::Null),
            "words": if words.is_empty() { Value::Null } else { json!(words) },
        });
        let _ = svc.taste_log().append(&taste_entry).await;
        taste_recorded = true;
    }

    // Queue an inbox notification so agents pick up the winning ops cleanly.
    let inbox_msg = json!({
        "id": format!("inbox-{}", Utc::now().timestamp_millis()),
        "kind": "try_pick",
        "roundId": updated_round.get("id").cloned().unwrap_or(Value::Null),
        "pick": pick_norm,
        "pickedName": chosen_option.as_ref().and_then(|o| o.get("name")).cloned().unwrap_or(Value::Null),
        "ops": chosen_option.as_ref().and_then(|o| o.get("ops")).cloned().unwrap_or(Value::Null),
        "words": words,
        "at": now_iso,
    });
    state.inbox.push(inbox_msg);

    Ok(json!({
        "round": updated_round,
        "pick": pick_norm,
        "chosen": chosen_option,
        "tasteRecorded": taste_recorded,
    }))
}

/// Record a pairwise A/B judgment (comparing variants or videos) and append to `taste_log`.
pub async fn record_judge_pair(
    svc: &AgentService,
    project_id: &str,
    state: &mut AgentState,
    input: &Value,
) -> Result<Value, AgentError> {
    let winner = input
        .get("winner")
        .or_else(|| input.get("pick"))
        .or_else(|| input.get("choice"))
        .and_then(Value::as_str)
        .map(|s| s.trim().to_ascii_uppercase())
        .filter(|s| !s.is_empty());

    let pair_id = input
        .get("pairId")
        .or_else(|| input.get("pair_id"))
        .or_else(|| input.get("id"))
        .and_then(Value::as_str)
        .map(ToString::to_string)
        .unwrap_or_else(|| format!("J{}", list_judgments(state).len() + 1));

    let criteria = input
        .get("criteria")
        .or_else(|| input.get("rubric"))
        .and_then(Value::as_str)
        .map(|s| clean_words(s, 160))
        .unwrap_or_else(|| "overall craft and clarity".to_string());

    let reason = input
        .get("reason")
        .or_else(|| input.get("note"))
        .and_then(Value::as_str)
        .map(|s| clean_words(s, MAX_NOTE_LEN))
        .unwrap_or_default();

    let variants = input
        .get("variants")
        .or_else(|| input.get("videos"))
        .or_else(|| input.get("options"))
        .cloned()
        .unwrap_or_else(|| json!([]));

    let now_iso = Utc::now().to_rfc3339();
    let entry = json!({
        "id": pair_id,
        "projectId": project_id,
        "winner": winner,
        "criteria": criteria,
        "reason": reason,
        "variants": variants,
        "scores": input.get("scores").cloned().unwrap_or(Value::Null),
        "at": now_iso,
    });

    let mut judgments = list_judgments(state);
    judgments.push(entry.clone());
    if judgments.len() > 40 {
        let drop_n = judgments.len() - 40;
        judgments.drain(0..drop_n);
    }
    state
        .extra
        .insert("judgments".to_string(), Value::Array(judgments));

    let mut taste_recorded = false;
    if winner.is_some() {
        let taste_entry = json!({
            "at": now_iso,
            "kind": "judge",
            "projectId": project_id,
            "pairId": pair_id,
            "winner": winner,
            "criteria": criteria,
            "reason": if reason.is_empty() { Value::Null } else { json!(reason) },
        });
        let _ = svc.taste_log().append(&taste_entry).await;
        taste_recorded = true;
    }

    Ok(json!({
        "judgment": entry,
        "tasteRecorded": taste_recorded,
    }))
}

/// How a question was answered (the original's questionAnswer).
fn question_answer(round: &Value) -> String {
    let pick = round["pick"].as_str().unwrap_or("");
    if pick == "yours" {
        return "your call".to_string();
    }
    if pick == "other" {
        return format!("\"{}\"", round["words"].as_str().unwrap_or(""));
    }
    round["options"]
        .as_array()
        .and_then(|options| options.iter().find(|option| option["letter"] == pick))
        .map_or_else(
            || pick.to_string(),
            |option| format!("{pick} ({})", option["name"].as_str().unwrap_or("")),
        )
}

/// Takes back question `id` while it waits (the original's tries.withdraw): the app stops showing
/// it. Answers the id now first in the app, or None; Err holds (not_found, words) or (bad_input,
/// words) for another round or one already answered.
pub(crate) fn withdraw_question(
    state: &mut AgentState,
    id: &str,
) -> Result<Option<String>, (&'static str, String)> {
    let mut rounds = list_tries(state);
    let Some(found) = rounds.iter_mut().find(|round| round["id"] == id) else {
        return Err((
            "not_found",
            format!("No question {id} (asked with notes {{action:\"ask\"}})."),
        ));
    };
    if found["kind"] != "question" {
        return Err((
            "bad_input",
            format!(
                "{id} is a round of versions, not a question: only questions asked with notes {{action:\"ask\"}} are withdrawn."
            ),
        ));
    }
    if found["status"] != "waiting" {
        let what = if found["status"] == "withdrawn" {
            "already withdrawn".to_string()
        } else {
            format!("answered ({})", question_answer(found))
        };
        return Err((
            "bad_input",
            format!("question {id} is {what}, not waiting."),
        ));
    }
    found["status"] = json!("withdrawn");
    found["withdrawnAt"] = json!(Utc::now().to_rfc3339());
    let next = rounds
        .iter()
        .find(|round| round["kind"] == "question" && round["status"] == "waiting")
        .and_then(|round| round["id"].as_str())
        .map(str::to_string);
    state
        .extra
        .insert("tries".to_string(), Value::Array(rounds));
    Ok(next)
}

/// Produce short human-readable summary lines for waiting/recent try rounds.
pub fn summary_lines(state: &AgentState) -> Vec<String> {
    let rounds = list_tries(state);
    rounds
        .iter()
        .rev()
        .take(5)
        .map(|r| {
            let id = r.get("id").and_then(Value::as_str).unwrap_or("?");
            let status = r.get("status").and_then(Value::as_str).unwrap_or("waiting");
            let q = r.get("question").and_then(Value::as_str).unwrap_or("");
            let pick = r
                .get("pick")
                .and_then(Value::as_str)
                .map(|p| format!(" -> {p}"))
                .unwrap_or_default();
            format!("{id} [{status}] {q}{pick}")
        })
        .collect()
}
