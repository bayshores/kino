//! `notes {action:"answer", id, rev, words, read_as}`: records the user's chat reply to a
//! checkpoint or approval. An approval id (Q1) answers the pending approval; "your call" leaves
//! the treatment pick or board open items to the agent; any other id answers a stop round.
//!
//! A round this app asked (`stops::StopRecord`) keeps its own shape, so the write gate, the
//! dashboard and the board gate read the answer: approve is `approved`, approve with notes
//! `approved_with_notes`, redo `rejected` and stop asking `approved`, with `answer` holding the
//! words and `readAs` the reading. Any other round (a critique stop) stores:
//! `status:"answered"` and `answer:{via, words, read_as, at, client, afterSeconds}`.
//!
//! A waiting round that no longer stands closes before the answer (stops::settle_waiting), and a
//! board answer freezes the board it showed or keeps it for the next round
//! (board::record_board_answer, by "chat"). A board redo or approve with notes names the shots
//! the reply names (board::named_shots), kept on the round as `named`. An answer that passed on a
//! built video with no stop left open ends with the final gates line (final_gates.rs).
//!
//! A board round that put the footage's shape to the person saves their answer as the brief's
//! `plays_on` line (`save_shape`); kino then resizes the scene (`update_scene` plus `frame_shot`
//! in one edit) and reframes a saved board's crops while keeping an approved board's approval
//! (`follow_shape` and `reframe_board_to`).

use chrono::{DateTime, SecondsFormat, Utc};
use kino_store::{AgentState, ApprovalAnswer, ApprovalRecord, ReadonlyProjectEntry, StoreError};
use serde_json::{Value, json};

use crate::AgentService;
use crate::brief_save::{Changes, Refusal, apply_changes, call_text, reply_count};
use crate::types::{AgentError, CallerContext, ToolResponse};

/// The longest reply kept, in characters (WORDS_LIMIT).
pub(crate) const WORDS_LIMIT: usize = 2000;
/// An answer sooner than this after the ask was not read by anyone (ANSWER_GAP_MS).
const ANSWER_GAP_MS: i64 = 5000;
/// How the agent may read a reply (READ_AS).
const READ_AS: [&str; 5] = [
    "approve",
    "approve with notes",
    "redo",
    "stop asking",
    NO_PERSON,
];
/// Nobody can answer (the task says so): the work goes on and the stop is kept as not seen.
pub(crate) const NO_PERSON: &str = "no person";
/// A line of a task that says so has at least this many words; "ok" or "go on" is a reply.
const NO_PERSON_WORDS: usize = 4;
const SILENT: &str = "silent by the person's call";
pub(crate) const DECIDE_BOARD: &str = "decide each, write your decisions in calls and empty open (edit board), then ask again: notes checkpoint {id:\"board\", fresh}.";

/// read_as as the agent may write it: trimmed, any case, "_" and "-" for spaces.
fn read_as_words(value: &Value) -> String {
    let Some(raw) = value.as_str() else {
        return String::new();
    };
    raw.trim()
        .to_lowercase()
        .replace(['_', '-'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

fn now_iso() -> String {
    Utc::now().to_rfc3339_opts(SecondsFormat::Millis, true)
}

/// The original's clock(at): the hours and minutes of an ISO time.
fn clock(at: &Value) -> String {
    at.as_str().unwrap_or("").chars().skip(11).take(5).collect()
}

pub(crate) async fn notes_answer(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    if crate::notes::by_person(caller) {
        return Err(AgentError::InvalidInput(
            "The person answers a stop on the dashboard (B2b) or in the chat, where you record it."
                .to_string(),
        ));
    }
    let id = input["id"].as_str().map(str::trim).unwrap_or("");
    if id.is_empty() {
        return Err(AgentError::InvalidInput(
            "answer needs id: the stop the person answered (C1, from its waiting_for_you answer)."
                .to_string(),
        ));
    }
    let approval_id =
        id.len() > 1 && id.starts_with(['Q', 'q']) && id[1..].chars().all(|c| c.is_ascii_digit());
    if approval_id && let Some(approval) = svc.dashboard_state().get_approval(id) {
        return answer_approval(svc, project_id, approval, input, caller).await;
    }

    // The project as it is now: one read-only parse for its revision, workPrint and board.
    let entry = svc.store().get_project_readonly(project_id).await?;
    let doc = entry.as_ref().map(|entry| entry.document.as_ref());
    let rev = entry.as_ref().map_or(0, |entry| entry.revision);
    let work = doc.map(crate::stops::work_print);
    let open: Vec<String> = doc
        .and_then(|doc| doc.board.as_ref())
        .map(|board| board.open.clone())
        .unwrap_or_default();
    let client = caller.client.clone();
    let your_call = read_as_words(&input["read_as"]) == "your call";
    let settings = svc.dashboard_state().settings();
    let (answered, after) = svc
        .agent_state()
        .update(project_id, |state| {
            let answered = if your_call {
                your_call_answer(state, input, &open, client.as_deref())
            } else {
                // A waiting round that no longer stands closes first (lapsed or allowed).
                crate::stops::settle_before_answer(state, &settings, doc, rev, work.as_deref());
                answer_step(state, input, (rev, doc), work.as_deref(), client.as_deref())
            };
            // A stop that passed: the state as saved, for the final gates after it.
            let passed = matches!(&answered, Ok(answered) if answered.data["passed"] == true);
            let nobody = answered
                .as_ref()
                .is_ok_and(|answered| answered.data["read_as"] == NO_PERSON);
            if passed && !nobody && state.plan.approved_at.is_none() {
                state.plan.approved_at = Some(chrono::Utc::now().to_rfc3339());
            }
            (answered, passed.then(|| state.clone()))
        })
        .await?;
    match answered {
        Ok(answered) => {
            Box::pin(finish_answer(
                svc, project_id, caller, answered, after, entry,
            ))
            .await
        }
        Err(refused) => Ok(crate::notes::refusal_response(refused)),
    }
}

/// What follows a recorded answer: the scene takes the shape it settled, the last stop of a built
/// video lists the final gates, and the app hears it. `after` is the state saved with an answer
/// that passed, `entry` the project it was asked on.
pub(crate) async fn finish_answer(
    svc: &AgentService,
    project_id: &str,
    caller: &CallerContext,
    mut answered: Answered,
    after: Option<AgentState>,
    entry: Option<ReadonlyProjectEntry>,
) -> Result<ToolResponse, AgentError> {
    let settings = svc.dashboard_state().settings();
    // The person's answer settled the shape: kino gives the scene that shape itself, in one
    // revision (after the answer is saved, since the edit saves through it), then says what is left.
    let mut reshaped = false;
    if let Some(named) = answered.shape_follow.take() {
        let line = match Box::pin(follow_shape(svc, project_id, named, caller)).await {
            Ok(line) => line,
            Err(error) => {
                let first: String = error
                    .lines()
                    .next()
                    .unwrap_or("")
                    .chars()
                    .take(160)
                    .collect();
                format!(
                    "shape: kino could not change the scene ({first}); next: the check's shape_guess fix."
                )
            }
        };
        if !line.is_empty() {
            answered.text = format!("{}\n{line}", answered.text);
            reshaped = true;
        }
    }
    // The last stop answered on a built video: every gate left before the final render, at once.
    if let Some(mut state) = after {
        // After a reshape the gates read the project and the state as they are now.
        let now = if reshaped {
            state = svc.agent_state().read(project_id).await?;
            svc.store().get_project_readonly(project_id).await?
        } else {
            None
        };
        let gates = crate::final_gates::final_gates_line(
            svc,
            project_id,
            now.as_ref().or(entry.as_ref()),
            &state,
            &settings,
        );
        if !gates.is_empty() {
            answered.text = format!("{}\n{gates}", answered.text);
        }
    }
    let mut events = Vec::new();
    if let Some(stop) = &answered.stop {
        let event = json!({
            "type": "stop_answered",
            "projectId": project_id,
            "id": stop,
            "approved": answered.data["passed"] == true && answered.data["read_as"] != NO_PERSON,
        });
        svc.emit_event(event.clone());
        events.push(event);
    }
    let mut data = answered.data;
    let next = match &answered.next_call {
        Some(call) => {
            data["nextCall"] = call.clone();
            call_text(call)
        }
        None => data["next"].as_str().unwrap_or("").to_string(),
    };
    Ok(ToolResponse::ok(data, answered.text)
        .with_next(next)
        .with_events(events))
}

/// What one recorded reply answers.
pub(crate) struct Answered {
    pub(crate) text: String,
    pub(crate) data: Value,
    pub(crate) next_call: Option<Value>,
    /// The stop round answered (none for "your call").
    stop: Option<String>,
    /// The shape the service gives the scene after the answer (save_shape), not sent to the agent.
    shape_follow: Follow,
}

impl Answered {
    /// "C1 rough: approve, ...": the answer without its steps.
    pub(crate) fn first_line(&self) -> &str {
        self.text.lines().next().unwrap_or("")
    }
}

/// An approval (Q1) the person answered in the chat counts as their answer on the dashboard: an
/// allowed call runs now. Their words are kept with it.
async fn answer_approval(
    svc: &AgentService,
    project_id: &str,
    approval: ApprovalRecord,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let id = approval.id.clone();
    let words = input["words"].as_str().map(str::trim).unwrap_or("");
    if words.is_empty() {
        return Err(AgentError::InvalidInput(format!(
            "answer needs words: what the person said about {id}, word for word."
        )));
    }
    let read = input["read_as"]
        .as_str()
        .map(|r| r.trim().to_lowercase())
        .unwrap_or_default();
    let asked = approval.input.as_ref().unwrap_or(&Value::Null);
    let may_go_on = crate::nobody::may_go_on(&approval.kinds, asked, &svc.config().data_dir);
    // A final approval "given" in the chat of a job nobody can answer is no one's.
    let away = svc.agent_state().read(project_id).await?;
    let away = crate::nobody::words(&away).map(str::to_string);
    let unseen = may_go_on && read.starts_with("approve") && away.is_some();
    let words = match &away {
        Some(away) if unseen => away.as_str(),
        _ => words,
    };
    let nobody = unseen || read_as_words(&input["read_as"]) == NO_PERSON;
    let decision = match read.as_str() {
        _ if unseen => kino_store::GO_ON,
        "approve" | "approve with notes" | "allow" | "yes" => "allow",
        "deny" | "redo" | "no" => "deny",
        _ if nobody => kino_store::GO_ON,
        _ => {
            return Err(AgentError::InvalidInput(format!(
                "read_as for {id} is approve or deny: what the person's words mean{}.",
                if may_go_on {
                    ", or no_person when your task says nobody can answer (words: that line of the task)"
                } else {
                    ""
                }
            )));
        }
    };
    let kinds = approval.kinds.iter().chain([&approval.kind]);
    if decision == "allow"
        && crate::approvals::asks_person(caller)
        && kinds
            .into_iter()
            .any(|kind| crate::approvals::only_person(kind))
    {
        return Ok(ToolResponse::error(
            "yours",
            format!(
                "{id} is allowed only by the person's own click ({}). Nothing was done.",
                approval.summary
            ),
        )
        .with_next("Tell them: Allow it in the kino app. Go on with the rest."));
    }
    if nobody && !may_go_on {
        let free = if approval.kinds.iter().any(|kind| kind == "overwrite-export") {
            " Render to a name no file has (out) instead."
        } else {
            ""
        };
        return Err(AgentError::InvalidInput(format!(
            "{id} needs a person ({}): with nobody there, leave it and say so in your last message.{free}",
            approval.summary
        )));
    }
    if let Some(owner) = approval.project_id.as_deref()
        && owner != project_id
    {
        return Err(AgentError::InvalidInput(format!(
            "{id} is for project {owner}, not {project_id}."
        )));
    }
    // Kept before the call runs, so what it asks next goes on by itself too; a person's answer
    // ends that.
    let state = svc.agent_state().read(project_id).await?;
    if nobody {
        if let Some(refused) = refuse_no_person(&state, words) {
            return Ok(crate::notes::refusal_response(refused));
        }
        // Answered already, perhaps by a person in the app just now: they are there.
        if approval.status != "pending" {
            let why = format!("{id} was already answered ({}).", approval.status);
            return Ok(ToolResponse::error("answered", why));
        }
        svc.agent_state()
            .update(project_id, |state| {
                crate::nobody::remember(state, words, &id);
            })
            .await?;
    } else {
        crate::nobody::person_answered(svc, project_id).await;
    }
    let answer = ApprovalAnswer {
        decision: decision.to_string(),
        always: false,
        note: if read == "approve with notes" && !unseen {
            words.to_string()
        } else {
            String::new()
        },
        via: "chat".to_string(),
        words: words.to_string(),
    };
    let answered = match svc
        .dashboard_state()
        .answer_approval(&id, answer, |entry| {
            crate::approvals::run_approved(svc, entry)
        })
        .await
    {
        Ok(answered) => answered,
        Err(StoreError::Coded {
            status, message, ..
        }) => {
            let code = if status == 409 {
                "answered"
            } else {
                "bad_input"
            };
            return Ok(ToolResponse::error(code, message));
        }
        Err(other) => return Err(other.into()),
    };
    let allowed = answered.status == "allowed" || nobody;
    let job = answered.result.as_ref().and_then(|r| r.job.clone());
    let what = if allowed {
        let result = answered
            .result
            .as_ref()
            .map_or(answered.summary.as_str(), |r| r.text.as_str());
        if nobody {
            format!("{}\n{result}", crate::nobody::approval_line(&answered.id))
        } else {
            format!("{} allowed in the chat: {result}", answered.id)
        }
    } else {
        format!("{} denied in the chat: {}", answered.id, answered.summary)
    };
    let next = if !allowed {
        "Do not send it again; ask the person what they want instead.".to_string()
    } else if let Some(job) = &job {
        format!("render {{action:\"wait\", job:\"{job}\"}} returns the file.")
    } else {
        "Go on.".to_string()
    };
    let mut data = json!({ "approval": answered.id, "status": answered.status, "next": next });
    if let Some(job) = &job {
        data["job"] = json!(job);
    }
    let event = json!({
        "type": match (nobody, allowed) {
            (true, _) => "approval_not_seen",
            (false, true) => "approval_allowed",
            (false, false) => "approval_denied",
        },
        "projectId": project_id,
        "approval": answered,
    });
    svc.emit_event(event.clone());
    Ok(ToolResponse::ok(data, format!("{what}\nnext: {next}"))
        .with_next(next)
        .with_events(vec![event]))
}

/// "your call": the person leaves the treatment pick (id treatments) or the board's open items
/// (id board) to the agent; the brief's log keeps their words.
pub(crate) fn your_call_answer(
    state: &mut AgentState,
    input: &Value,
    open: &[String],
    client: Option<&str>,
) -> Result<Answered, Refusal> {
    let asked = input["id"].as_str().unwrap_or("").trim().to_lowercase();
    let theirs = input["words"].as_str().map(str::trim).unwrap_or("");
    if theirs.is_empty() || theirs.chars().count() > WORDS_LIMIT {
        return Err(Refusal::new(
            "bad_input",
            format!("words is the person's reply, word for word (1-{WORDS_LIMIT} characters)."),
        ));
    }
    if !crate::treatments::leaves_it_to_you(theirs) {
        return Err(Refusal::new(
            "bad_input",
            "Their words do not say \"your call\": read them as approve, approve with notes or redo, or record what they said.",
        ));
    }
    let log_answer = |state: &mut AgentState, q: String| {
        let mut changes = Changes {
            log: vec![json!({ "q": q, "a": theirs, "kind": "question" })],
            ..Changes::default()
        };
        apply_changes(state, &mut changes, &json!({}), client)
            .map_err(|error| Refusal::new("bad_input", error.to_string()))
    };
    if matches!(asked.as_str(), "treatments" | "treatment" | "pick") {
        let has_list = state
            .brief
            .as_ref()
            .is_some_and(|brief| !brief["treatments"]["list"].is_null());
        if !has_list {
            return Err(Refusal::new(
                "bad_input",
                "Save the 5 treatments first (notes brief fields.treatments), then the pick.",
            ));
        }
        log_answer(state, crate::treatments::PICK_QUESTION.to_string())?;
        let next = "pick one yourself and say why a viewer would retell it (1 to 80 characters): notes brief fields.treatments {pick:\"A\", why}.";
        return Ok(Answered {
            text: format!(
                "recorded: they left the treatment pick to you (\"your call\").\nstep: {next}"
            ),
            data: json!({ "status": "your_call", "open": ["treatment pick"], "next": next }),
            next_call: Some(
                json!({ "tool": "notes", "input": crate::treatments::own_pick_input() }),
            ),
            stop: None,
            shape_follow: None,
        });
    }
    if asked == "board" && !open.is_empty() {
        let q: String = format!("Open: {}", open.join(" \u{b7} "))
            .chars()
            .take(300)
            .collect();
        log_answer(state, q)?;
        state.left_to_agent = Some(json!({ "open": open, "words": theirs, "at": now_iso() }));
        let items = open
            .iter()
            .enumerate()
            .map(|(index, item)| format!("{}. {item}", index + 1))
            .collect::<Vec<_>>()
            .join(" \u{b7} ");
        let count = if open.len() == 1 {
            "1 open item".to_string()
        } else {
            format!("{} open items", open.len())
        };
        return Ok(Answered {
            text: format!(
                "recorded: they left {count} to you (\"your call\"): {items}\nstep: {DECIDE_BOARD}"
            ),
            data: json!({ "status": "your_call", "open": open, "next": DECIDE_BOARD }),
            next_call: Some(
                json!({ "tool": "library", "input": { "topic": "op", "name": "board" } }),
            ),
            stop: None,
            shape_follow: None,
        });
    }
    let which = if asked == "board" {
        "this board has none"
    } else {
        "id \"board\""
    };
    Err(Refusal::new(
        "bad_input",
        format!(
            "\"your call\" leaves the board's open items ({which}) or the treatment pick (id \"treatments\") to you. A stop that waits for an approval passes on approve, approve with notes or redo: record their words with one of those."
        ),
    ))
}

/// How an answered round passed (howPassed), for the refusal of a second answer.
pub(crate) fn how_passed(round: &Value) -> String {
    let status = round["status"].as_str().unwrap_or("");
    if status == crate::stops::NO_PERSON_STATUS {
        return format!("{}, {}", crate::stops::UNSEEN, clock(&round["answeredAt"]));
    }
    if status == "allowed" {
        let at = if round["allowedAt"].is_null() {
            &round["askedAt"]
        } else {
            &round["allowedAt"]
        };
        if round["allowedBy"] == "same-work" {
            return format!(
                "passed with {}, {}",
                round["covers"].as_str().unwrap_or(""),
                clock(at)
            );
        }
        let by = match round["allowedBy"].as_str() {
            Some("chat") => "allowed in chat",
            Some("controls") => "allowed by the person's controls",
            Some(crate::stops::BY_AUTO) => "allowed by Auto mode",
            _ => "allowed",
        };
        return format!("{by}, {}", clock(at));
    }
    // The original's answer object, or this app's flat answer (readAs, via, answeredAt).
    let answer = &round["answer"];
    let read = answer["read_as"]
        .as_str()
        .or_else(|| round["readAs"].as_str())
        .unwrap_or(status);
    let via = answer["via"].as_str().or_else(|| round["via"].as_str());
    let in_kino = if matches!(via, Some("dashboard" | "desktop")) {
        " in kino"
    } else {
        ""
    };
    let silent = if answer["silent"] == true || round["silent"] == true {
        format!(", {SILENT}")
    } else {
        String::new()
    };
    let at = if answer["at"].is_null() {
        &round["answeredAt"]
    } else {
        &answer["at"]
    };
    // A chat answer is the agent's report: kino saw nobody.
    let told = if via == Some("chat") {
        ", told by the agent from chat"
    } else {
        ""
    };
    format!("{read}{in_kino}{told}{silent}, {}", clock(at))
}

fn closest_read(read: &str) -> Option<&'static str> {
    READ_AS
        .iter()
        .map(|candidate| (*candidate, strsim::levenshtein(read, candidate)))
        .filter(|(_, distance)| *distance <= 3)
        .min_by_key(|(_, distance)| *distance)
        .map(|(candidate, _)| candidate)
}

/// The person's chat reply to a stop round (answerStep). `rev` and `work` are the project's
/// revision and workPrint now.
/// Splits a reply into sentences after `.`, `!`, or `?` followed by whitespace, or at line breaks.
fn sentences(words: &str) -> Vec<&str> {
    let chars: Vec<(usize, char)> = words.char_indices().collect();
    let mut parts = Vec::new();
    let mut start = 0;
    let mut i = 0;
    while i < chars.len() {
        let c = chars[i].1;
        let after_end = i > 0 && matches!(chars[i - 1].1, '.' | '!' | '?') && c.is_whitespace();
        if !after_end && c != '\n' {
            i += 1;
            continue;
        }
        parts.push(&words[start..chars[i].0]);
        let mut j = i;
        while j < chars.len()
            && (if after_end {
                chars[j].1.is_whitespace()
            } else {
                chars[j].1 == '\n'
            })
        {
            j += 1;
        }
        start = chars.get(j).map_or(words.len(), |entry| entry.0);
        i = j;
    }
    parts.push(&words[start..]);
    parts
}

/// The person's answer to a stop's shape question, saved as the brief's plays_on line (the
/// original's saveShape): their words name a shape, and the line holds the sentence that names
/// it; else they left it to kino, which follows the footage. A line already saved this way changes
/// nothing, and a brief they confirmed stays confirmed. Returns the answer's shape line and the
/// shape the service then gives the scene (follow_shape): the named one, `Some(None)` for the
/// footage's, or None when the scene already follows the footage.
fn save_shape(
    state: &mut AgentState,
    shape: &Value,
    words: &str,
    client: Option<&str>,
) -> Result<(String, Follow), Refusal> {
    use crate::brief_save::named_shape_reply;
    let named = named_shape_reply(words);
    let footage = shape["footage"].as_str().unwrap_or("");
    let sentence = named.map_or(words, |named| {
        sentences(words)
            .into_iter()
            .find(|part| named_shape_reply(part) == Some(named))
            .unwrap_or(words)
    });
    let quote: String = sentence.trim().chars().take(200).collect();
    let line = match named {
        Some(named) => {
            json!({ "text": format!("{named} (their words)"), "by": "you", "quote": quote, "named": named })
        }
        None => {
            json!({ "text": format!("{footage}, like the footage"), "by": "you", "quote": quote, "named": false })
        }
    };
    let before = state
        .brief
        .as_ref()
        .map_or(Value::Null, |brief| brief["fields"]["plays_on"].clone());
    let same = before["by"] == "you"
        && before["text"] == line["text"]
        && before["quote"] == line["quote"]
        && before["named"] == line["named"];
    let confirmed = state
        .brief
        .as_ref()
        .is_some_and(crate::brief_save::is_confirmed);
    if !same {
        let mut changes = Changes {
            lines: vec![("plays_on".to_string(), Some(line))],
            ..Changes::default()
        };
        apply_changes(state, &mut changes, &json!({}), client)
            .map_err(|error| Refusal::new("bad_input", error.to_string()))?;
        if confirmed && let Some(brief) = state.brief.as_mut() {
            brief["confirmedRev"] = brief["rev"].clone();
        }
    }
    let rev = state
        .brief
        .as_ref()
        .map_or(0, |brief| brief["rev"].as_u64().unwrap_or(0));
    // A reply with no shape word never leaves the frame a guess for the agent to fix.
    Ok(match named {
        Some(named) => (
            format!("shape: they named {named}; saved as plays_on (brief r{rev})"),
            Some(Some(named)),
        ),
        None if shape["followed"] == true => (
            format!(
                "shape: no shape named: it stays {footage} like the footage; saved as plays_on (brief r{rev})"
            ),
            None,
        ),
        None => (
            format!("shape: no shape named: kino follows the footage ({footage})"),
            Some(None),
        ),
    })
}

/// The shape the scene takes after a shape answer: the named one, `Some(None)` for the footage's.
type Follow = Option<Option<&'static str>>;

/// The scene takes `named` (a shape the person named) or, with None, the shape most of its
/// footage has, plus `frame_shot` on every footage layer, in one edit.
/// Returns the receipt line, or "" when the scene already has that shape; `Err` holds
/// why the edit failed.
async fn follow_shape(
    svc: &AgentService,
    project_id: &str,
    named: Option<&str>,
    caller: &CallerContext,
) -> Result<String, String> {
    use crate::board_ask::{
        aspect_label, follow_ops, majority_shape, size_like_footage, size_of_shape,
    };
    use kino_blocks::footage_plan::layout::shape_of;
    let fail = |error: AgentError| error.to_string();
    let Some(entry) = svc
        .store()
        .get_project_readonly(project_id)
        .await
        .map_err(|error| fail(error.into()))?
    else {
        return Ok(String::new());
    };
    let doc = entry.document.as_ref();
    let Some(scene) = crate::check_facts::video_scene(doc) else {
        return Ok(String::new());
    };
    let footage = majority_shape(&crate::board_ask::footage_sizes(svc, doc));
    let Some(target) = named.or(footage.as_ref().map(|found| found.shape)) else {
        return Ok(String::new());
    };
    if shape_of(scene.width, scene.height) == target {
        return Ok(String::new());
    }
    let state = svc
        .agent_state()
        .read(project_id)
        .await
        .map_err(|error| fail(error.into()))?;
    // Back to the shape kino moved away from at the import: its own size again.
    let before = state.extra.get("shapeFollowed").and_then(|followed| {
        let from = followed["from"].as_array()?;
        Some((from.first()?.as_f64()?, from.get(1)?.as_f64()?))
    });
    let own = (scene.width, scene.height);
    let size = match (named, &footage) {
        (None, Some(found)) => size_like_footage(own, found.example),
        (Some(named), Some(found)) if named == found.shape => size_like_footage(own, found.example),
        (Some(named), _) => match before {
            Some(from) if shape_of(from.0, from.1) == named => (from.0 as i64, from.1 as i64),
            _ => size_of_shape(own, named),
        },
        (None, None) => return Ok(String::new()),
    };
    let codes = crate::refs::assign_codes(&state.codes, doc, &Default::default());
    let name = crate::refs::ref_name(&scene.id, &codes);
    let scene_ref = (doc.scenes.len() > 1).then_some(name.as_str());
    // Layers by code: two clips may share a name, and frame_shot must reach each one.
    let ops = follow_ops(scene, size, scene_ref, |layer| {
        crate::refs::ref_name(&layer.id, &codes)
    });
    let shots = ops
        .get(1)
        .and_then(|op| op["layers"].as_array())
        .map_or(0, Vec::len);
    let receipt = Box::pin(crate::edit::handle_edit(
        svc,
        &json!({ "project": project_id, "ops": ops }),
        caller,
    ))
    .await
    .map_err(fail)?;
    if !receipt.ok {
        return Err(receipt.text);
    }
    let rev = receipt.data["rev"]
        .as_u64()
        .map_or_else(|| "?".to_string(), |rev| rev.to_string());
    let (width, height) = size;
    let label = aspect_label(width as f64, height as f64);
    let like = if named.is_some() {
        ""
    } else {
        " like the footage"
    };
    let what = format!("{name} {label} ({width}x{height}){like}");
    let who = match named {
        Some(named) => format!("they named {named}: kino made"),
        None => "no shape named: kino made".to_string(),
    };
    let framed = if shots > 0 {
        format!(
            " and re-framed {shots} shot{} (frame_shot)",
            if shots == 1 { "" } else { "s" }
        )
    } else {
        String::new()
    };
    // A board saved before: its crops take the new shape too.
    let board = reframe_board_to(svc, project_id, (width as f64, height as f64))
        .await
        .unwrap_or_default();
    let board = if board.is_empty() {
        board
    } else {
        format!("\n{board}")
    };
    Ok(format!(
        "shape: {who} {what}{framed}, rev {rev}. Undo: history.{board}"
    ))
}

/// After kino gave the scene `size` (follow_shape): each board crop becomes the widest window of
/// the new shape around its old center, kept inside its file (board::reframe_board), in one save.
/// An approved board keeps its approval: its copy takes the same crops and the change is logged
/// as one revision line (`board::reframe_approved`). Returns the answer's line, or "".
async fn reframe_board_to(
    svc: &AgentService,
    project_id: &str,
    frame: (f64, f64),
) -> Result<String, AgentError> {
    let Some(entry) = svc.store().get_project(project_id).await? else {
        return Ok(String::new());
    };
    let Some(board) = entry
        .document
        .board
        .as_ref()
        .filter(|b| !b.shots.is_empty())
    else {
        return Ok(String::new());
    };
    let records = svc.media().read_all_records().unwrap_or_default();
    let size_of = |src: &str| {
        let id = kino_store::parse_media_source(src)?.id;
        let record = records.iter().find(|record| record.id == id)?;
        let number = |key: &str| record.extra.get(key).and_then(Value::as_f64).unwrap_or(0.0);
        let (width, height) = (number("width"), number("height"));
        (width > 0.0 && height > 0.0).then_some((width, height))
    };
    let Some((mut done, shots)) = crate::board::reframe_board(board, frame, size_of) else {
        return Ok(String::new());
    };
    let board_rev = board.rev + 1;
    done.rev = board_rev;
    let mut after = entry.document.clone();
    after.board = Some(done);
    let saved = svc
        .store()
        .update_project(project_id, after, entry.revision, Default::default())
        .await?;
    let label = crate::board_ask::aspect_label(frame.0, frame.1);
    let rev = saved.entry.revision;
    let (before, now) = (&entry.document, &saved.entry.document);
    let logged = svc
        .agent_state()
        .update(project_id, |state| {
            let line = crate::board::reframe_approved(state, frame, size_of, &label, rev);
            crate::board::settle_board(state, before, now, rev);
            line
        })
        .await?;
    let numbers: Vec<String> = shots.iter().map(usize::to_string).collect();
    let stands = if logged.is_empty() {
        ""
    } else {
        "; the approval stands, logged as a revision"
    };
    Ok(format!(
        "board: {} {} ({}) re-framed to {label}, each the widest window around its old crop's center (board r{board_rev}, rev {rev}){stands}. look {{mode:\"board\"}} shows it.",
        shots.len(),
        if shots.len() == 1 { "shot" } else { "shots" },
        numbers.join(", ")
    ))
}

/// Why a stop cannot go on as "nobody can answer", or None: the words are too short to be the
/// task's own line, or a person already answered a stop of this video in kino.
fn refuse_no_person(state: &AgentState, words: &str) -> Option<Refusal> {
    if let Some(seen) = state.stops.iter().rev().find(|round| {
        let via = round["via"]
            .as_str()
            .or_else(|| round["answer"]["via"].as_str());
        matches!(via, Some("dashboard" | "desktop"))
    }) {
        return Some(Refusal::new(
            "bad_input",
            format!(
                "A person answered {} in kino, so there is somebody to ask: notes {{action:\"wait\"}}.",
                seen["id"].as_str().unwrap_or("a stop")
            ),
        ));
    }
    (words.split_whitespace().count() < NO_PERSON_WORDS).then(|| {
        Refusal::new(
            "bad_input",
            "no_person needs words: the line of your task that says nobody can answer, word for word. With a person there, wait for their answer.",
        )
    })
}

pub(crate) fn answer_step(
    state: &mut AgentState,
    input: &Value,
    found: (u64, Option<&kino_schema::Document>),
    work: Option<&str>,
    client: Option<&str>,
) -> Result<Answered, Refusal> {
    let (rev, doc) = found;
    let asked = input["id"].as_str().unwrap_or("").trim().to_string();
    let lower = asked.to_lowercase();
    let id_of = |round: &Value| round["id"].as_str().unwrap_or("").to_string();
    // The id (C1), or the stop's name as the docs write it (board): the one waiting, else the latest asked.
    let of_kind: Vec<usize> = (0..state.stops.len())
        .filter(|&i| state.stops[i]["kind"].as_str() == Some(lower.as_str()))
        .collect();
    let index = state
        .stops
        .iter()
        .position(|round| id_of(round).to_lowercase() == lower)
        .or_else(|| {
            of_kind
                .iter()
                .rev()
                .find(|&&i| state.stops[i]["status"] == "waiting")
                .copied()
        })
        .or_else(|| of_kind.last().copied());
    let Some(index) = index else {
        let so_far = if state.stops.is_empty() {
            String::new()
        } else {
            let listed: Vec<String> = state
                .stops
                .iter()
                .map(|round| {
                    format!(
                        "{} ({})",
                        id_of(round),
                        round["kind"].as_str().unwrap_or("")
                    )
                })
                .collect();
            format!(" Asked so far: {}.", listed.join(", "))
        };
        return Err(Refusal::new(
            "not_found",
            format!("kino never asked {asked} in this project.{so_far}"),
        ));
    };
    let round = state.stops[index].clone();
    let id = id_of(&round);
    let kind = round["kind"].as_str().unwrap_or("").to_string();
    let round_rev = round["rev"].as_u64();
    let ask_again = format!("Ask again: notes {{action:\"checkpoint\", id:\"{kind}\"}}.");
    let stale = |message: String| {
        Refusal::new("stale_rev", message)
            .with("asked", json!(round_rev))
            .with("now", json!(rev))
    };
    let status = round["status"].as_str().unwrap_or("");
    // This app's answered rounds: approved, approved with notes and rejected (a redo).
    if matches!(
        status,
        "answered"
            | "allowed"
            | "approved"
            | "approved_with_notes"
            | "rejected"
            | crate::stops::NO_PERSON_STATUS
    ) {
        let passed = how_passed(&round).replace("allowed by the person's settings", "allowed");
        return Err(Refusal::new(
            "answered",
            format!(
                "{id} is already answered ({passed}). If they changed their mind, make the change and ask again."
            ),
        ));
    }
    // The person pressed reopen in kino (this app stores it as cleared).
    if matches!(status, "reopened" | "cleared") {
        return Err(Refusal::new(
            "reopened",
            format!("{id} was reopened by the person in kino. {ask_again}"),
        ));
    }
    if status == "lapsed" {
        if let Some(by) = round["lapsedBy"].as_str() {
            let again = state
                .stops
                .iter()
                .find(|entry| entry["id"] == by)
                .and_then(|entry| entry["kind"].as_str())
                .unwrap_or(&kind);
            return Err(Refusal::new(
                "reopened",
                format!(
                    "{id} no longer waits: the person reopened {by} in kino. Ask again: notes {{action:\"checkpoint\", id:\"{again}\"}}."
                ),
            ));
        }
        if let Some(why) = round["lapsedFor"].as_str() {
            return Err(stale(format!(
                "{id} no longer waits: this video has no {kind} stop now ({why}). Nothing to record; go on."
            )));
        }
        return Err(stale(format!(
            "{id} showed rev {}, and the project is rev {rev} now. {ask_again}",
            round_rev.map_or_else(String::new, |r| r.to_string())
        )));
    }
    let words = input["words"].as_str().unwrap_or("");
    if words.trim().is_empty() {
        return Err(Refusal::new(
            "bad_input",
            format!(
                "words is the person's reply to {id}, word for word (1\u{2013}{WORDS_LIMIT} characters)."
            ),
        ));
    }
    let length = words.chars().count();
    if length > WORDS_LIMIT {
        return Err(Refusal::new(
            "bad_input",
            format!(
                "words is at most {WORDS_LIMIT} characters (it has {length}): record the part of their reply that answers {id}, word for word."
            ),
        ));
    }
    let mut read_as = read_as_words(&input["read_as"]);
    if !READ_AS.contains(&read_as.as_str()) {
        let mut refused = Refusal::new(
            "bad_input",
            "read_as is approve, approve with notes, redo or stop asking (how you read their reply), or no_person when your task says nobody can answer (words: that line of the task).",
        );
        if let Some(near) = closest_read(&read_as) {
            refused = refused.with("didYouMean", json!(near));
        }
        return Err(refused);
    }
    // With the job on record as one nobody can answer, an approval from the chat is no one's: it
    // is kept as not seen, under the task's own line.
    let away = crate::nobody::words(state).map(str::to_string);
    let unseen = read_as.starts_with("approve") && away.is_some();
    let words = match &away {
        Some(away) if unseen => away.as_str(),
        _ => words,
    };
    if unseen {
        read_as = NO_PERSON.to_string();
    } else if read_as == NO_PERSON
        && let Some(refused) = refuse_no_person(state, words)
    {
        return Err(refused);
    }
    let nobody = read_as == NO_PERSON;
    // A round this app asked with the notes stop action has no revision: nothing to compare.
    if let Some(round_rev) = round_rev {
        let given = input["rev"]
            .as_f64()
            .filter(|r| r.fract() == 0.0 && *r >= 0.0);
        let Some(given) = given else {
            return Err(Refusal::new(
                "bad_input",
                format!(
                    "rev is the revision {id} showed (rev {round_rev}, in its waiting_for_you answer)."
                ),
            ));
        };
        // An answer covers only the version the person was shown.
        let round_work = round["work"]
            .as_str()
            .or_else(|| round["workPrint"].as_str());
        let moved = round_rev != rev && !(work.is_some() && round_work == work);
        if given as u64 != round_rev || moved {
            return Err(stale(if moved {
                format!(
                    "{id} showed rev {round_rev}, and the project is rev {rev} now. {ask_again}"
                )
            } else {
                format!(
                    "{id} showed rev {round_rev}, not rev {given}: record their reply with rev:{round_rev}."
                )
            }));
        }
    }
    let now = Utc::now();
    let asked_at = round["askedAt"]
        .as_str()
        .or_else(|| round["createdAt"].as_str())
        .and_then(|at| DateTime::parse_from_rfc3339(at).ok());
    let waited = asked_at.map(|at| (now - at.with_timezone(&Utc)).num_milliseconds());
    if let Some(waited) = waited
        && !nobody
        && waited < ANSWER_GAP_MS
    {
        let seconds = waited.max(0) / 1000;
        return Err(Refusal::new(
            "too_fast",
            format!(
                "{id} was asked {seconds} s ago: nobody reads a stop that fast. Send the ask and record the reply they send."
            ),
        )
        .with("seconds", json!(seconds)));
    }
    let offered = round["offer"]
        .as_array()
        .is_some_and(|offer| !offer.is_empty());
    if read_as == "stop asking" && !offered {
        return Err(Refusal::new(
            "not_offered",
            format!(
                "{id} did not offer \"stop asking\" (only the first of rough, color and sound does). Read their reply as approve, approve with notes or redo, or ask once what they meant."
            ),
        ));
    }

    let at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let after_seconds = waited.unwrap_or(0).max(0) / 1000;
    // A plain approval of a sound stop with no music keeps the video silent: whose call that was.
    let no_music = &round["noMusic"];
    let silent = !(no_music.is_null() || no_music == false || no_music == "")
        && matches!(read_as.as_str(), "approve" | "stop asking");
    let client_value = client.map_or(Value::Null, |c| json!(c));
    // The shots a storyboard redo or approve with notes names: the step says which to change.
    let shown = if kind == "board" {
        crate::board::shown_ids(&round, doc)
    } else {
        Vec::new()
    };
    let named = if kind == "board" && matches!(read_as.as_str(), "redo" | "approve with notes") {
        crate::board::named_shots(words, &shown)
    } else {
        Vec::new()
    };
    let which = if named.is_empty() {
        String::new()
    } else {
        format!(" ({})", crate::board::named_words(&named, &shown))
    };
    let ours = serde_json::from_value::<crate::stops::StopRecord>(round.clone()).is_ok();
    let stored = &mut state.stops[index];
    if ours {
        // This app's shape: the gate, the dashboard and the board gate read status and answer.
        stored["status"] = json!(match read_as.as_str() {
            "approve with notes" => "approved_with_notes",
            "redo" => "rejected",
            NO_PERSON => crate::stops::NO_PERSON_STATUS,
            _ => "approved",
        });
        stored["answer"] = json!(words);
        stored["readAs"] = json!(read_as);
        stored["via"] = json!("chat");
        stored["answeredAt"] = json!(at);
        stored["client"] = client_value.clone();
        stored["afterSeconds"] = json!(after_seconds);
        if silent {
            stored["silent"] = json!(true);
        }
        if !named.is_empty() {
            stored["named"] = json!(named);
        }
    } else {
        stored["status"] = json!("answered");
        let mut answer = json!({
            "via": "chat",
            "words": words,
            "read_as": read_as,
            "at": at,
            "client": client_value,
            "afterSeconds": after_seconds,
        });
        if silent {
            answer["silent"] = json!(true);
        }
        if !named.is_empty() {
            answer["named"] = json!(named);
        }
        stored["answer"] = answer;
    }
    // A board answer freezes the board it showed (approve), or keeps it for the next round (redo).
    if kind == "board"
        && let Some(doc) = doc
    {
        crate::board::record_board_answer(state, doc, &id, &read_as, "chat");
    }
    if read_as == "stop asking" {
        state.stop_asking = Some(json!({
            "stop": id,
            "words": words,
            "at": at,
            "client": client_value,
            "undoneAt": null,
        }));
    }
    let by_itself = nobody && crate::nobody::words(state).is_some();
    if nobody {
        crate::nobody::remember(state, words, &id);
    } else {
        crate::nobody::person_is_here(state);
    }
    // The ask also put the footage's shape to the person: their answer is the plays_on line. With
    // nobody there the scene follows the footage, and no line says a person chose that.
    let (shape_said, shape_follow) = if round["shape"].is_object() && nobody {
        (
            String::new(),
            (round["shape"]["followed"] != true).then_some(None),
        )
    } else if round["shape"].is_object() {
        save_shape(state, &round["shape"], words.trim(), client)?
    } else {
        (String::new(), None)
    };
    let (count, _, _, _) = reply_count(state);
    let limit = crate::brief::REPLY_LIMIT;
    let check_first = if kind == "board" { "" } else { "check, " };
    let next = match read_as.as_str() {
        "approve" => "say \"Read as: approve\" in one line, then go on.".to_string(),
        "approve with notes" => format!(
            "say \"Read as: approve with notes (<what>)\" in one line, make those changes{which}, then go on."
        ),
        "redo" => format!(
            "say \"Read as: redo (<what>)\" in one line; fix only what they named{which}, {check_first}then ask again: notes {{action:\"checkpoint\", id:\"{kind}\"}}."
        ),
        NO_PERSON => "go on. Your last message says which stops no person saw.".to_string(),
        _ => "say in one line that you go on without stopping for rough, color and sound; go on."
            .to_string(),
    };
    // The critique stop: a fix is made once (no critic round after), a keep stands as their waiver.
    let said = if kind == "critique" {
        if nobody {
            "leave those lines as they are and go on; your last message names them.".to_string()
        } else if read_as == "redo" {
            "make each change they asked for (only those), then check and go on: their answer clears the lines.".to_string()
        } else {
            "the lines stay as they are, in their words; go on to the final render.".to_string()
        }
    } else {
        next
    };
    let mut lines = vec![if nobody {
        format!("{id} {kind}: {}, never approved.", crate::stops::UNSEEN)
    } else {
        format!(
            "{id} {kind}: {read_as}, recorded {after_seconds} s after asking \u{b7} replies {count} of {limit}"
        )
    }];
    if unseen {
        lines.push("Not recorded as approve: nobody can answer during this job, so no person said it. A person here now answers in kino.".to_string());
    } else if by_itself {
        lines.push("Recorded by itself: nobody can answer during this job.".to_string());
    } else if nobody {
        lines.push("From here on this project's stops and its final approval are recorded the same way by themselves, until a person writes or answers in the app.".to_string());
    }
    if read_as == "stop asking" {
        lines.push("rough, color and sound are set to allow for this video (set in chat, recorded by the agent; the person can undo it in kino).".to_string());
    }
    if silent {
        let why = if no_music == "search" {
            "they picked none of the measured songs"
        } else {
            "they sent no track and sound search is off"
        };
        lines.push(format!(
            "No music: {SILENT} ({why}). Your final message says so; never that they asked for silence."
        ));
    }
    if !shape_said.is_empty() {
        lines.push(shape_said);
    }
    lines.push(format!("step: {said}"));
    let (count, questions, playbacks, stops) = reply_count(state);
    let mut data = json!({
        "id": id,
        "kind": kind,
        "rev": round["rev"],
        "read_as": read_as,
        "passed": matches!(read_as.as_str(), "approve" | "approve with notes" | "stop asking" | NO_PERSON),
        "afterSeconds": after_seconds,
        "replies": { "count": count, "limit": limit, "questions": questions, "playbacks": playbacks, "stops": stops },
        "next": said,
    });
    if silent {
        data["silent"] = json!(SILENT);
    }
    let next_call = matches!(read_as.as_str(), "redo" | "approve with notes").then(|| {
        json!({ "tool": "edit", "input": { "ops": [{ "op": "update_layer", "layer": "<the layer they named>", "properties": { "<field>": "<new value>" } }] } })
    });
    Ok(Answered {
        text: lines.join("\n"),
        data,
        next_call,
        stop: Some(id),
        shape_follow,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_shape_answer_is_saved_as_plays_on_in_their_words() {
        let shape = json!({ "scene": "s1", "footage": "landscape", "size": [1920, 1080] });
        let brief = json!({ "rev": 2, "confirmedRev": 2, "fields": {}, "log": [] });
        let mut state = AgentState {
            brief: Some(brief),
            ..AgentState::default()
        };
        let line = save_shape(
            &mut state,
            &shape,
            "Looks great. Make it for my phone!\nThanks",
            None,
        )
        .unwrap();
        assert_eq!(
            line,
            (
                "shape: they named portrait; saved as plays_on (brief r3)".to_string(),
                Some(Some("portrait"))
            )
        );
        let brief = state.brief.as_ref().unwrap();
        assert_eq!(
            brief["fields"]["plays_on"]["quote"],
            "Make it for my phone!"
        );
        assert_eq!(brief["fields"]["plays_on"]["named"], "portrait");
        assert_eq!(brief["confirmedRev"], 3);
        // The same answer again changes nothing.
        save_shape(
            &mut state,
            &shape,
            "Looks great. Make it for my phone!\nThanks",
            None,
        )
        .unwrap();
        assert_eq!(state.brief.as_ref().unwrap()["rev"], 3);
        // A place word outside a place phrase names nothing: kino follows the footage.
        let followed = json!({ "scene": "s1", "footage": "landscape", "size": [1920, 1080], "followed": true });
        let line = save_shape(&mut state, &followed, "love the story", None).unwrap();
        assert_eq!(
            line,
            (
                "shape: no shape named: it stays landscape like the footage; saved as plays_on (brief r4)".to_string(),
                None
            )
        );
        let plays = &state.brief.as_ref().unwrap()["fields"]["plays_on"];
        assert_eq!(plays["text"], "landscape, like the footage");
        assert_eq!(plays["named"], false);
        // Not followed yet: kino gives the scene the footage's shape itself.
        let (line, follow) = save_shape(&mut state, &shape, "your call", None).unwrap();
        assert_eq!(
            (line.as_str(), follow),
            (
                "shape: no shape named: kino follows the footage (landscape)",
                Some(None)
            )
        );

        // Verify aspect-reshape sizing and follow-up ops.
        use crate::board_ask::{follow_ops, size_like_footage, size_of_shape};
        assert_eq!(size_of_shape((1280.0, 720.0), "portrait"), (720, 1280));
        assert_eq!(size_of_shape((1080.0, 1920.0), "square"), (1920, 1920));
        assert_eq!(
            size_like_footage((1080.0, 1920.0), (1280.0, 720.0)),
            (1920, 1080)
        );
        let mut scene = kino_schema::create_document().scenes.remove(0);
        let mut clip = kino_schema::create_layer(kino_schema::LayerType::Video);
        clip.id = "clip-a".to_string();
        scene.layers.push(clip);
        assert_eq!(
            follow_ops(&scene, (720, 1280), Some("s2"), |layer| layer.id.clone()),
            vec![
                json!({ "op": "update_scene", "sceneId": "s2", "properties": { "width": 720, "height": 1280 } }),
                json!({ "op": "frame_shot", "layers": ["clip-a"] }),
            ]
        );

        // A board re-framed to 9:16: each boxed crop becomes the widest window around its old
        // center inside its file; an approved copy takes the same crops,
        // logged as one revision line.
        assert_eq!(
            crate::board::reframe_crop(
                [0.0, 0.0, 100.0, 100.0],
                (1920.0, 1080.0),
                (1080.0, 1920.0)
            ),
            [34.2, 0.0, 31.6, 100.0]
        );
        assert_eq!(
            crate::board::reframe_crop(
                [80.0, 10.0, 20.0, 20.0],
                (1920.0, 1080.0),
                (1080.0, 1920.0)
            ),
            [68.4, 0.0, 31.6, 100.0]
        );
        let shot: kino_schema::BoardShot = serde_json::from_value(json!({
            "id": "S1", "cue": 0, "dur": 2, "pacing": "beat_cut", "media": "/api/media/clip-a",
            "in": 0, "crop": [0, 0, 100, 100], "subject": "none", "follow": "steady",
            "text": "none", "sound": "none", "why": "the hook",
            "alts": [{ "crop": "whole", "why": "wide" }]
        }))
        .unwrap();
        let mut whole = shot.clone();
        whole.crop = kino_schema::BoardCrop::Keyword("whole".to_string());
        let board = kino_schema::Board {
            rev: 2,
            music: "none".to_string(),
            calls: Vec::new(),
            open: Vec::new(),
            shots: vec![whole, shot],
            extra: Default::default(),
        };
        let size_of = |src: &str| (src == "/api/media/clip-a").then_some((1920.0, 1080.0));
        let (framed, shots) =
            crate::board::reframe_board(&board, (1080.0, 1920.0), size_of).unwrap();
        assert_eq!(shots, vec![2]);
        assert_eq!(
            framed.shots[1].crop,
            kino_schema::BoardCrop::Box([34.2, 0.0, 31.6, 100.0])
        );
        assert!(crate::board::reframe_board(&framed, (1080.0, 1920.0), size_of).is_none());
        let mut approved = AgentState::default();
        approved.stops.push(
            json!({ "id": "C1", "kind": "board", "status": "approved", "readAs": "approve" }),
        );
        approved.boards.push(
            json!({ "stop": "C1", "at": "2026-01-01T00:00:00Z", "by": "chat", "copy": board }),
        );
        let line =
            crate::board::reframe_approved(&mut approved, (1080.0, 1920.0), size_of, "9:16", 7);
        assert_eq!(
            line,
            "revision: 1 shot (2) re-framed to 9:16: kino gave the scene that shape; each crop is the widest window around its old center"
        );
        assert_eq!(
            approved.boards[0]["copy"]["shots"][1]["crop"],
            json!([34.2, 0.0, 31.6, 100.0])
        );
        assert_eq!(approved.boards[0]["revisions"][0]["rev"], 7);
    }
}
