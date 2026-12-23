//! The one place an answer to a stop round is written. The chat (`stop_answer::answer_step`) and
//! the app (`stops::dashboard_answer`) both record through `record_answer`, so a round holds the
//! same fields and has the same effects whichever way the person answered.

use chrono::{DateTime, SecondsFormat, Utc};
use kino_store::{AgentState, StoreError};
use serde_json::{Value, json};

use crate::AgentService;
use crate::brief_save::Refusal;
use crate::stop_answer::{Follow, NO_PERSON, save_shape, shape_line};
use crate::stops::{AnsweredOn, StopDecision, StopStatus, dashboard_answer};
use crate::types::CallerContext;

/// Where the person's answer came from: the app, or the chat (as the agent reports it).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Via {
    App,
    Chat,
}

/// A reply to a stop round, read as one of READ_AS. In the app `words` may be empty.
pub(crate) struct Reply<'a> {
    pub(crate) words: &'a str,
    pub(crate) read_as: &'a str,
    pub(crate) via: Via,
    pub(crate) client: Option<&'a str>,
}

/// What recording a reply settled.
pub(crate) struct Recorded {
    pub(crate) id: String,
    pub(crate) kind: String,
    pub(crate) after_seconds: i64,
    pub(crate) silent: bool,
    /// The storyboard shots the words name, as " (shots 2 and 3)", else empty.
    pub(crate) which: String,
    pub(crate) shape_said: String,
    pub(crate) follow: Follow,
}

/// Milliseconds from the ask to `now`; None for a round without its time.
pub(crate) fn waited_ms(round: &Value, now: DateTime<Utc>) -> Option<i64> {
    let asked = round["askedAt"]
        .as_str()
        .or_else(|| round["createdAt"].as_str())?;
    let asked = DateTime::parse_from_rfc3339(asked).ok()?;
    Some((now - asked.with_timezone(&Utc)).num_milliseconds())
}

/// The one place an answer to stop round `index` is written, from the app and from the chat, once
/// the caller checked that the round waits. Only the answer's own fields change. It freezes or
/// keeps the board, passes the plan and settles the shape the round asked about.
pub(crate) fn record_answer(
    state: &mut AgentState,
    index: usize,
    doc: Option<&kino_schema::Document>,
    reply: &Reply<'_>,
) -> Result<Recorded, Refusal> {
    let Reply {
        words,
        read_as,
        via,
        client,
    } = *reply;
    let nobody = read_as == NO_PERSON;
    let round = state.stops[index].clone();
    let text = |key: &str| round[key].as_str().unwrap_or("").to_string();
    let (id, kind) = (text("id"), text("kind"));
    let (stored_via, board_by) = match via {
        Via::App => ("desktop", "dashboard"),
        Via::Chat => ("chat", "chat"),
    };
    let now = Utc::now();
    let at = now.to_rfc3339_opts(SecondsFormat::Millis, true);
    let after_seconds = waited_ms(&round, now).unwrap_or(0).max(0) / 1000;
    // A plain approval of a sound stop with no music keeps the video silent: whose call that was.
    let no_music = &round["noMusic"];
    let silent = !(no_music.is_null() || no_music == false || no_music == "")
        && matches!(read_as, "approve" | "stop asking");
    // The shots a storyboard redo or approve with notes names: the step says which to change.
    let shown = if kind == "board" {
        crate::board::shown_ids(&round, doc)
    } else {
        Vec::new()
    };
    let named = if kind == "board" && matches!(read_as, "redo" | "approve with notes") {
        crate::board::named_shots(words, &shown)
    } else {
        Vec::new()
    };
    let which = if named.is_empty() {
        String::new()
    } else {
        format!(" ({})", crate::board::named_words(&named, &shown))
    };
    // This app's rounds, and an older kino's open stop, say the answer in their status.
    let ours = StopStatus::of(&round) == Some(StopStatus::Open)
        || serde_json::from_value::<crate::stops::StopRecord>(round.clone()).is_ok();
    let stored = &mut state.stops[index];
    if ours {
        // The gate, the dashboard and the board gate read status and answer.
        stored["status"] = json!(match read_as {
            "approve with notes" => StopStatus::ApprovedWithNotes,
            "redo" => StopStatus::Rejected,
            NO_PERSON => StopStatus::NoPerson,
            _ => StopStatus::Approved,
        });
        if !words.is_empty() {
            stored["answer"] = json!(words);
        }
        stored["readAs"] = json!(read_as);
        stored["via"] = json!(stored_via);
        stored["answeredAt"] = json!(at);
        stored["client"] = json!(client);
        stored["afterSeconds"] = json!(after_seconds);
        if silent {
            stored["silent"] = json!(true);
        }
        if !named.is_empty() {
            stored["named"] = json!(named);
        }
    } else {
        stored["status"] = json!(StopStatus::Answered);
        let mut answer = json!({
            "via": stored_via,
            "words": words,
            "read_as": read_as,
            "at": at,
            "client": client,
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
        crate::board::record_board_answer(state, doc, &id, read_as, board_by);
    }
    if read_as == "stop asking" {
        state.stop_asking = Some(json!({
            "stop": id,
            "words": words,
            "at": at,
            "client": client,
            "undoneAt": null,
        }));
    }
    if nobody {
        crate::nobody::remember(state, words, &id);
    } else {
        crate::nobody::person_is_here(state);
        if read_as != "redo" && state.plan.approved_at.is_none() {
            state.plan.approved_at = Some(now.to_rfc3339());
        }
    }
    // The ask also put the footage's shape to the person: their answer is the plays_on line. With
    // nobody there, or an Approve with no words in the app, the scene follows the footage and no
    // line quotes a person.
    let (shape_said, follow) = if !round["shape"].is_object() {
        (String::new(), None)
    } else if nobody || words.trim().is_empty() {
        (
            String::new(),
            (round["shape"]["followed"] != true).then_some(None),
        )
    } else {
        save_shape(state, &round["shape"], words.trim(), client)?
    };
    Ok(Recorded {
        id,
        kind,
        after_seconds,
        silent,
        which,
        shape_said,
        follow,
    })
}

/// The field of an answered round that says since when kino gives the scene the answer's shape.
const SHAPING_SINCE: &str = "shapingSince";
/// The longest an answered round holds the agent for that: an app that closed in the middle never
/// says it is done.
const SHAPING_LIMIT_MS: i64 = 120_000;

/// True while kino gives the scene the shape an answer in the app settled. Until it is done the
/// round holds the agent as a waiting one does (`stops::check_write_gate`, `stop_wait`).
pub(crate) fn takes_shape(round: &Value) -> bool {
    round[SHAPING_SINCE]
        .as_str()
        .and_then(|since| DateTime::parse_from_rfc3339(since).ok())
        .is_some_and(|since| {
            (Utc::now() - since.with_timezone(&Utc)).num_milliseconds() < SHAPING_LIMIT_MS
        })
}

/// An answer in the app that also gives the scene a new shape: `told`, the agent's inbox line,
/// is held until `finish_shape` made that shape.
pub(crate) struct HeldAnswer {
    named: Option<&'static str>,
    told: Value,
}

/// Tells the agent the answer to the round at `index` (`told`), or, when the scene takes a new
/// shape first, marks the round and hands the line back.
pub(crate) fn tell_or_hold(
    state: &mut AgentState,
    index: usize,
    follow: Follow,
    told: Value,
) -> Option<HeldAnswer> {
    let Some(named) = follow else {
        state.inbox.push(told);
        return None;
    };
    state.stops[index][SHAPING_SINCE] = json!(Utc::now().to_rfc3339());
    Some(HeldAnswer { named, told })
}

/// Gives the scene the shape of a held answer, then in one save the round no longer holds the
/// agent and the agent hears the answer and what changed.
async fn finish_shape(
    svc: &AgentService,
    project_id: &str,
    id: &str,
    held: HeldAnswer,
    caller: &CallerContext,
) -> Result<(), StoreError> {
    let line = shape_line(svc, project_id, held.named, caller).await;
    svc.agent_state()
        .update(project_id, |state| {
            for round in state.stops.iter_mut().filter(|round| {
                round["id"]
                    .as_str()
                    .is_some_and(|own| own.eq_ignore_ascii_case(id))
            }) {
                if let Some(round) = round.as_object_mut() {
                    round.remove(SHAPING_SINCE);
                }
            }
            let stop = held.told["stopId"].clone();
            state.inbox.push(held.told);
            if !line.is_empty() {
                let mut shaped = crate::notes::inbox_entry("stop", line);
                shaped["stopId"] = stop;
                state.inbox.push(shaped);
            }
        })
        .await
}

/// The person's answer to stop `id` in the app: recorded on the project as it is now, then the
/// scene takes the shape it settled, and only then the agent hears both. `Err` says why the
/// answer was not recorded.
pub async fn answer_in_app(
    svc: &AgentService,
    project_id: &str,
    id: &str,
    decision: StopDecision,
    words: &str,
    caller: &CallerContext,
) -> Result<(), String> {
    let failed = |what: &str, why: StoreError| format!("{what} failed: {why}");
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await
        .map_err(|why| failed("Read project", why))?;
    let doc = entry.as_ref().map(|entry| entry.document.as_ref());
    let work = doc.map(crate::stops::work_print);
    let on = AnsweredOn {
        doc,
        rev: entry.as_ref().map_or(0, |entry| entry.revision),
        work: work.as_deref(),
    };
    let settings = svc.dashboard_state().settings();
    let held = svc
        .agent_state()
        .update(project_id, |state| {
            dashboard_answer(state, &settings, &on, id, decision, Some(words))
        })
        .await
        .map_err(|why| failed("Save stop answer", why))??;
    if let Some(held) = held {
        finish_shape(svc, project_id, id, held, caller)
            .await
            .map_err(|why| failed("Save stop answer", why))?;
    }
    tell_answered(svc, project_id, id, decision != StopDecision::Reject);
    Ok(())
}

pub(crate) fn tell_answered(
    svc: &AgentService,
    project_id: &str,
    stop: &str,
    approved: bool,
) -> Value {
    let event = json!({
        "type": "stop_answered",
        "projectId": project_id,
        "id": stop,
        "approved": approved,
    });
    svc.emit_event(event.clone());
    event
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::ToolVerb;

    /// Between the answer in the app and the scene's new shape the agent neither hears "Go on"
    /// nor edits the old frame; then it reads both lines at once.
    #[tokio::test]
    async fn the_agent_hears_an_answer_in_the_app_once_the_scene_has_its_shape() {
        let dir = std::env::temp_dir().join(format!("kino-shape-{}", uuid::Uuid::new_v4()));
        let svc = AgentService::open(crate::ServiceConfig::new(&dir)).expect("open");
        let (you, agent) = (
            CallerContext::for_channel("desktop"),
            CallerContext::for_channel("mcp"),
        );
        let mut doc = kino_schema::create_document();
        (doc.scenes[0].width, doc.scenes[0].height) = (1920.0, 1080.0);
        let made = svc.store().create_project(doc, None).await.expect("create");
        let (pid, id) = (made.document.id.as_str(), "C1");
        svc.agent_state()
            .update(pid, |state| {
                state.stops = vec![json!({ "id": id, "kind": "rough", "status": "waiting",
                    "question": "", "askedAt": "2026-01-01T00:00:00Z", "rev": 1,
                    "shape": { "scene": "16:9", "footage": "landscape", "size": [1920, 1080] } })];
            })
            .await
            .expect("stop");
        let wait = json!({ "project": pid, "action": "wait", "id": id, "seconds": 0 });
        let edit = json!({ "project": pid, "ops": [{ "op": "add_layer", "layerType": "text",
            "name": "Title", "properties": { "text": "Hi" } }] });

        let on = AnsweredOn {
            doc: None,
            rev: 1,
            work: None,
        };
        let settings = svc.dashboard_state().settings();
        let words = Some("Make it for my phone");
        let held = svc
            .agent_state()
            .update(pid, |state| {
                dashboard_answer(
                    state,
                    &settings,
                    &on,
                    id,
                    StopDecision::ApproveWithNotes,
                    words,
                )
            })
            .await
            .expect("save")
            .expect("answer")
            .expect("a new shape");
        let early = svc.call(ToolVerb::Notes, wait.clone(), agent.clone()).await;
        let early = early.expect("wait");
        assert_eq!(early.data["status"], "waiting", "{}", early.text);
        assert!(!early.text.contains("approved"), "{}", early.text);
        let refused = svc.call(ToolVerb::Edit, edit.clone(), agent.clone()).await;
        assert!(matches!(refused, Err(crate::AgentError::Stopped(_))));

        finish_shape(&svc, pid, id, held, &you)
            .await
            .expect("shape");
        let entry = svc.store().get_project_readonly(pid).await.expect("read");
        let entry = entry.expect("project");
        let scene = &entry.document.scenes[0];
        assert_eq!((scene.width, scene.height), (1080.0, 1920.0));
        let done = svc.call(ToolVerb::Notes, wait, agent).await.expect("wait");
        assert_eq!(done.data["status"], "approved_with_notes");
        let said = done.text.find("C1 rough approved by the person in kino");
        let shaped = done.text.find("shape: they named portrait: kino made");
        assert!(said.is_some() && said < shaped, "{}", done.text);
        // The answer no longer holds anyone, nor does one whose app closed in the middle.
        let mut state = svc.agent_state().read(pid).await.expect("state");
        let round = &mut state.stops[0];
        assert!(round.get(SHAPING_SINCE).is_none());
        round[SHAPING_SINCE] = json!("2026-01-01T00:00:00Z");
        assert!(!takes_shape(round));
        let _ = std::fs::remove_dir_all(dir);
    }
}
