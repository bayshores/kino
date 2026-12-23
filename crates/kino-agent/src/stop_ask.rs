//! `notes {action:"checkpoint", id}`: which stop the call names, and the rough, color, sound and
//! critique stops (the storyboard's own ask is board_ask.rs).
//!
//! The stop's name is read from `id`, `kind` or `stop`. A call that names no stop is refused with
//! the names, so no nameless stop is ever kept.

use kino_schema::{DashboardSettings, Document};
use kino_store::AgentState;
use serde_json::{Value, json};

use crate::AgentService;
use crate::board_ask::{Stepped, ask_next, checked_line, other_waits};
use crate::board_look::sec;
use crate::brief_save::Refusal;
use crate::stops::StopKind;
use crate::types::{AgentError, CallerContext, ToolResponse};

/// The stops a checkpoint can ask, in order.
pub(crate) const STOP_NAMES: [&str; 5] = ["board", "rough", "color", "sound", "critique"];

/// The stop a checkpoint names: the first of `id`, `kind` and `stop` that is a stop's name (or
/// another word for it, such as "storyboard" or "mix"), else the stop an asked id (C2) was for.
pub(crate) fn stop_named(input: &Value, state: &AgentState) -> Option<&'static str> {
    let given = || {
        ["id", "kind", "stop"]
            .iter()
            .filter_map(|key| input[*key].as_str())
            .map(str::trim)
    };
    let name_of = |raw: &str| {
        let raw = raw.to_lowercase();
        if matches!(raw.as_str(), "critique" | "critic") {
            return Some("critique");
        }
        match StopKind::parse(&raw.replace(' ', "-")) {
            StopKind::Final | StopKind::Custom => None,
            kind => Some(kind.as_str()),
        }
    };
    given().find_map(name_of).or_else(|| {
        given().find_map(|raw| {
            let round = state.stops.iter().rev().find(|round| {
                round["id"]
                    .as_str()
                    .is_some_and(|id| id.eq_ignore_ascii_case(raw))
            })?;
            name_of(round["kind"].as_str()?)
        })
    })
}

/// The first line of a stop's ask: what it shows and the question.
fn headline(kind: &str, id: &str, seconds: f64) -> String {
    let (label, question) = match kind {
        "rough" => ("Rough cut", "do the story, the order and the pacing work?"),
        "color" => (
            "Color pass",
            "do the colors, the light and the contrast look right?",
        ),
        "sound" => (
            "Sound pass",
            "do the music, the voice and the sounds work together?",
        ),
        _ => (
            "Critic's open lines",
            "make these changes, or keep the moments as they are?",
        ),
    };
    format!("{label} ({id}), {} s: {question}", sec(seconds))
}

fn waiting(round: &Value) -> Stepped {
    let id = round["id"].as_str().unwrap_or("").to_string();
    let kind = round["kind"].as_str().unwrap_or("").to_string();
    let rev = round["rev"].as_u64().unwrap_or(0);
    let ask = round["question"].as_str().unwrap_or("").to_string();
    let step = if kind == "critique" {
        // The dashboard shows no critique stop: this one is asked in the chat.
        format!(
            "ask the person in the chat, then notes {{action:\"answer\", id:\"{id}\", rev:{rev}, words, read_as}} (redo: make the changes; approve: keep the moments)."
        )
    } else {
        ask_next(&id, rev)
    };
    let next = if kind == "critique" {
        json!({ "action": "answer", "id": id, "rev": rev, "words": "<their reply, word for word>", "read_as": "<approve or redo>" })
    } else {
        json!({ "action": "wait", "id": id })
    };
    Stepped {
        text: format!("waiting_for_you {id} {kind} \u{b7} rev {rev}\nask:\n{ask}\nstep: {step}"),
        data: json!({
            "status": "waiting_for_you", "id": id, "kind": kind, "rev": rev, "ask": ask,
            "offer": round["offer"], "next": step,
        }),
        next: format!("notes {next}"),
    }
}

/// The work a stop is asked on: the video, its revision and workPrint, what the agent says of it
/// and (critique) the scene and its open lines.
pub(crate) struct Asked<'a> {
    pub doc: &'a Document,
    pub rev: u64,
    pub work: &'a str,
    pub said: Option<&'a str>,
    pub client: Option<&'a str>,
    pub critique: Option<(String, Vec<String>)>,
}

/// One checkpoint on the agent state (one write): closes a waiting round that no longer stands,
/// skips a short video, asks a waiting stop again, says when it already passed, passes by the
/// person's settings, else asks the person.
pub(crate) fn checkpoint_step(
    state: &mut AgentState,
    settings: &DashboardSettings,
    kind: &str,
    on: &Asked<'_>,
) -> Result<Stepped, Refusal> {
    let (doc, rev, work) = (on.doc, on.rev, on.work);
    crate::stops::settle_waiting(state, settings, Some(doc), rev, Some(work));
    let (skip_under, allowed, by) = crate::stops::stop_rule(state, settings, kind);
    let seconds = doc
        .scenes
        .iter()
        .map(|scene| scene.duration)
        .fold(0.0, f64::max);
    if let Some(under) = skip_under.filter(|under| seconds < *under as f64) {
        let reason = format!("under {under} s");
        return Ok(Stepped {
            text: format!(
                "{kind} skipped: this video is {} s, {reason}. Go on.",
                sec(seconds)
            ),
            data: json!({ "status": "skipped", "kind": kind, "reason": reason }),
            next: String::new(),
        });
    }
    if !crate::viewer::has_brief(state) {
        return Err(Refusal::new(
            "brief_first",
            "Save the brief first (library guide direction): a stop checks the work against it.",
        ));
    }
    if let Some(round) = (state.stops.iter().rev()).find(|round| round["status"] == "waiting") {
        return Ok(if round["kind"] == kind {
            waiting(round)
        } else {
            other_waits(round)
        });
    }
    if kind != "critique"
        && let Some(round) = state.stops.iter().rev().find(|round| round["kind"] == kind)
        && round["workPrint"] == work
        && crate::order::round_passed(state, round)
    {
        let id = round["id"].as_str().unwrap_or("");
        return Ok(Stepped {
            text: format!(
                "{id} {kind} passed ({}); nothing changed since. Go on.",
                crate::stop_answer::how_passed(round)
            ),
            data: json!({ "status": "passed", "id": id, "kind": kind, "rev": round["rev"] }),
            next: String::new(),
        });
    }
    let id = format!("C{}", state.next_stop.max(1));
    let at = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let mut round = json!({
        "id": id, "kind": kind, "status": "waiting", "question": "", "askedAt": at, "rev": rev,
        "workPrint": work, "client": on.client, "offer": [],
    });
    if let Some((scene, _)) = &on.critique {
        round["scene"] = json!(scene);
    }
    let switchable = crate::order::SWITCHABLE.contains(&kind);
    let asking_off = switchable && crate::order::stop_asking_on(state);
    let passes = asking_off || (allowed && !crate::stops::for_the_person(state, kind));
    if passes {
        round["status"] = json!("allowed");
        round["allowedBy"] = json!(if asking_off { "chat" } else { by });
        round["allowedAt"] = round["askedAt"].clone();
    } else {
        // "stop asking" is offered on the first of rough, color and sound.
        let offer = switchable
            && !state.stops.iter().any(|round| {
                !round["rev"].is_null()
                    && round["kind"]
                        .as_str()
                        .is_some_and(|kind| crate::order::SWITCHABLE.contains(&kind))
            });
        let mut ask = vec![headline(kind, &id, seconds)];
        if let Some(said) = on.said {
            ask.push(said.to_string());
        }
        for line in on.critique.iter().flat_map(|(_, lines)| lines) {
            ask.push(format!("- {line}"));
        }
        if let Some(scene) = doc.scenes.iter().find(|scene| !scene.is_component) {
            let film = crate::drawn_film::DrawnFilm::of(scene);
            ask.push(match kind {
                "rough" | "color" => film.programs_line(),
                "sound" => film.sounds_line(),
                _ => String::new(),
            });
        }
        if switchable {
            ask.push(checked_line(state, rev, "cropLine"));
            ask.push(checked_line(state, rev, "askLine"));
        }
        if offer {
            round["offer"] = json!(["stop asking"]);
            ask.push(
                "Say \"stop asking\" and I go on without stopping for rough, color and sound."
                    .to_string(),
            );
        }
        ask.retain(|line| !line.is_empty());
        round["question"] = json!(ask.join("\n"));
    }
    state.next_stop = state.next_stop.max(1) + 1;
    state.stops.push(round.clone());
    if state.stops.len() > kino_store::MAX_STOPS {
        let excess = state.stops.len() - kino_store::MAX_STOPS;
        state.stops.drain(0..excess);
    }
    if passes {
        let who = if asking_off {
            "they said \"stop asking\""
        } else if by == crate::stops::BY_AUTO {
            "Auto mode"
        } else {
            "the person's settings"
        };
        let next = "say in one line what you checked, then go on.";
        return Ok(Stepped {
            text: format!("{id} {kind} allowed ({who}).\nstep: {next}"),
            data: json!({ "status": "allowed", "id": id, "kind": kind, "rev": rev, "next": next }),
            next: String::new(),
        });
    }
    let mut asked = waiting(&round);
    if kind != "critique"
        && (state.checked.as_ref()).is_none_or(|checked| checked["rev"].as_u64() != Some(rev))
    {
        asked.text.push_str(&format!(
            "\nrev {rev} has no full check yet: run check {{}} while they look."
        ));
    }
    Ok(asked)
}

/// notes {action:"checkpoint", id}: the storyboard's step, or one of the other stops.
pub(crate) async fn notes_checkpoint(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
    caller: &CallerContext,
) -> Result<ToolResponse, AgentError> {
    let before = svc.agent_state().read(project_id).await?;
    let Some(kind) = stop_named(input, &before) else {
        let call = r#"notes {"action":"checkpoint","id":"rough"}"#;
        return Ok(ToolResponse::error(
            "bad_input",
            format!(
                "No stop was made: a checkpoint names one of {}, such as {call}. Another question for the person: notes {{action:\"ask\", question, options}}.",
                STOP_NAMES.join(", ")
            ),
        ));
    };
    if kind == "board" {
        return crate::board_ask::notes_checkpoint(svc, project_id, input, caller).await;
    }
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let doc = entry.document.as_ref();
    let work = crate::stops::work_print(doc);
    let critique = (kind == "critique")
        .then(|| crate::critique::lines_to_ask(&before, doc, input["scene"].as_str()))
        .flatten();
    if kind == "critique" && critique.is_none() {
        return Ok(ToolResponse::error(
            "nothing_open",
            "The critic left no open line for the person: go on.",
        ));
    }
    let settings = svc.dashboard_state().settings();
    let on = Asked {
        doc,
        rev: entry.revision,
        work: &work,
        said: ["reason", "text", "summary"]
            .iter()
            .filter_map(|key| input[*key].as_str())
            .map(str::trim)
            .find(|said| !said.is_empty()),
        client: caller.client.as_deref(),
        critique,
    };
    let (stepped, created, gone_on) = svc
        .agent_state()
        .update(project_id, |state| {
            let before = state.next_stop;
            let stepped = checkpoint_step(state, &settings, kind, &on);
            let created = (state.next_stop != before)
                .then(|| state.stops.last().cloned())
                .flatten();
            let gone_on = stepped.as_ref().ok().and_then(|stepped| {
                let found = (entry.revision, doc);
                crate::nobody::answer_for(state, stepped, found, &work, on.client)
            });
            (stepped, created, gone_on)
        })
        .await?;
    if let Some((answered, after)) = gone_on {
        return Box::pin(crate::stop_answer::finish_answer(
            svc,
            project_id,
            caller,
            answered,
            Some(after),
            Some(entry),
        ))
        .await;
    }
    let stepped = match stepped {
        Ok(stepped) => stepped,
        Err(refused) => return Ok(crate::notes::refusal_response(refused)),
    };
    let mut response = ToolResponse::ok(stepped.data, stepped.text);
    if !stepped.next.is_empty() {
        response = response.with_next(stepped.next);
    }
    if let Some(stop) = created {
        let event = crate::notes::emit_project_event(
            svc,
            project_id,
            json!({ "type": "stop_created", "projectId": project_id, "stop": stop }),
        )
        .await;
        response = response.with_events(vec![event]);
    }
    Ok(response)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_checkpoint_asks_the_stop_it_names_and_refuses_other_names() {
        let mut state = AgentState {
            brief: Some(json!({ "rev": 1, "fields": {} })),
            next_stop: 2,
            ..AgentState::default()
        };
        // A nameless stop an older kino left behind is no stop.
        state
            .stops
            .push(json!({ "id": "S1", "kind": "checkpoint", "status": "open" }));
        for named in [
            json!({ "id": "rough" }),
            json!({ "kind": "Rough cut" }),
            json!({ "stop": "roughcut" }),
        ] {
            assert_eq!(stop_named(&named, &state), Some("rough"), "{named}");
        }
        assert_eq!(stop_named(&json!({ "id": "S1" }), &state), None);
        assert_eq!(stop_named(&json!({ "id": "final" }), &state), None);
        assert_eq!(stop_named(&json!({}), &state), None);

        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 15.0;
        let settings = DashboardSettings::default();
        let on = Asked {
            doc: &doc,
            rev: 4,
            work: "w1",
            said: Some("The middle is shorter now."),
            client: None,
            critique: None,
        };
        let asked = checkpoint_step(&mut state, &settings, "rough", &on).unwrap();
        assert!(
            asked.text.starts_with(
                "waiting_for_you C2 rough \u{b7} rev 4\nask:\nRough cut (C2), 15 s: do the story"
            ),
            "{}",
            asked.text
        );
        assert!(asked.text.contains("\nThe middle is shorter now.\n"));
        assert_eq!(asked.next, r#"notes {"action":"wait","id":"C2"}"#);
        assert_eq!(crate::stops::waiting_stop(&state).unwrap().id, "C2");
        // Asked again, it is the same stop; another stop waits its turn.
        checkpoint_step(&mut state, &settings, "rough", &on).unwrap();
        let other = checkpoint_step(&mut state, &settings, "color", &on).unwrap();
        assert!(
            other.text.contains("C2 (rough cut) waits"),
            "{}",
            other.text
        );
        assert_eq!(state.stops.len(), 2);
        assert_eq!(stop_named(&json!({ "id": "C2" }), &state), Some("rough"));
        // Approved: the same work passes, the next stop offers no "stop asking" again.
        state.stops[1]["status"] = json!("approved");
        let passed = checkpoint_step(&mut state, &settings, "rough", &on).unwrap();
        assert_eq!(passed.data["status"], "passed", "{}", passed.text);
        checkpoint_step(&mut state, &settings, "color", &on).unwrap();
        assert_eq!(state.stops[2]["offer"], json!([]));
        // A short video has no such stop.
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 6.0;
        let on = Asked { doc: &doc, ..on };
        let short = checkpoint_step(&mut state, &settings, "sound", &on).unwrap();
        assert_eq!(short.data["status"], "skipped");
    }
}
