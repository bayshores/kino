//! A job nobody watches: the task said no person can answer, and one answer recorded that
//! (`read_as:"no_person"`). From then on this project's stops (board, rough, color, sound, the
//! critic's lines) and the final approval go on by themselves. Each is kept as not seen by a
//! person, never as approved, and the answer says so.
//!
//! The first thing a person writes or answers in the app ends it (`person_is_here`): the next stop
//! waits for them again.

use kino_schema::{DashboardSettings, Document};
use kino_store::AgentState;
use serde_json::json;

use crate::AgentService;
use crate::board_ask::Stepped;
use crate::stop_answer::Answered;
use crate::types::CallerContext;

/// The agent state's key: `{words, id, at}`.
const KEY: &str = "nobody";

/// The task's own line that nobody can answer, when an answer of this job recorded it.
pub(crate) fn words(state: &AgentState) -> Option<&str> {
    state.extra.get(KEY)?["words"].as_str()
}

/// An answer recorded that nobody can answer: `id` is the stop or approval it was given for.
pub(crate) fn remember(state: &mut AgentState, words: &str, id: &str) {
    let at = chrono::Utc::now().to_rfc3339();
    let told = json!({ "words": words, "id": id, "at": at });
    state.extra.entry(KEY.to_string()).or_insert(told);
}

/// A person wrote or answered: later stops wait for them.
pub fn person_is_here(state: &mut AgentState) {
    state.extra.remove(KEY);
}

/// The same for a project by id. Writes nothing when nobody had recorded that they are away.
pub async fn person_answered(svc: &AgentService, project_id: &str) {
    let away = svc.agent_state().read(project_id).await;
    if away.is_ok_and(|state| words(&state).is_some()) {
        // Not saved: the next stop goes on by itself, and still says no person saw it.
        let _ = svc.agent_state().update(project_id, person_is_here).await;
    }
}

/// A stop that was just asked with nobody there: recorded at once as not seen. None when a person
/// may answer it, or when it does not wait.
pub(crate) fn answer_for(
    state: &mut AgentState,
    stepped: &Stepped,
    found: (u64, &Document),
    work: &str,
    client: Option<&str>,
) -> Option<(Answered, AgentState)> {
    if stepped.data["status"] != "waiting_for_you" {
        return None;
    }
    let input = json!({
        "id": stepped.data["id"], "rev": stepped.data["rev"],
        "words": words(state)?, "read_as": "no_person",
    });
    let (rev, doc) = found;
    let answered =
        crate::stop_answer::answer_step(state, &input, (rev, Some(doc)), Some(work), client);
    Some((answered.ok()?, state.clone()))
}

/// The rough, color and sound stops a final render still waits for, recorded as not seen: one line
/// for each. The storyboard is asked through its own checkpoint, which reads the board first.
/// A render from the app is the person's own: they are there, so nothing is recorded.
pub(crate) async fn pass_open_stops(
    svc: &AgentService,
    project_id: &str,
    settings: &DashboardSettings,
    (rev, doc): (u64, &Document),
    caller: &CallerContext,
) -> Result<Vec<String>, kino_store::StoreError> {
    if caller.channel == "desktop" {
        return Ok(Vec::new());
    }
    let client = caller.client.as_deref();
    let state = svc.agent_state().read(project_id).await?;
    let open = |state: &AgentState| -> Vec<&'static str> {
        let open = crate::order::open_stops(state, settings, doc);
        open.into_iter().map(|(kind, _)| kind).collect()
    };
    let waits = open(&state);
    if words(&state).is_none() || waits.is_empty() || waits.contains(&"board") {
        return Ok(Vec::new());
    }
    let work = crate::stops::work_print(doc);
    svc.agent_state()
        .update(project_id, |state| {
            let mut lines = Vec::new();
            for kind in open(state) {
                let on = crate::stop_ask::Asked {
                    doc,
                    rev,
                    work: &work,
                    said: None,
                    client,
                    critique: None,
                };
                let Ok(asked) = crate::stop_ask::checkpoint_step(state, settings, kind, &on) else {
                    continue;
                };
                if let Some((gone_on, _)) = answer_for(state, &asked, (rev, doc), &work, client) {
                    lines.push(gone_on.first_line().to_string());
                }
            }
            lines
        })
        .await
}

/// The approval this very call went on with when nobody was there to give it: "Q2". None once a
/// person allowed it or renders it from the app.
pub(crate) async fn unseen_approval(
    svc: &AgentService,
    project_id: &str,
    rev: u64,
    caller: &CallerContext,
) -> Result<Option<String>, kino_store::StoreError> {
    if let Some(approved) = &caller.approved {
        let known = svc.dashboard_state().get_approval(&approved.id);
        let unseen = known.filter(|a| a.status == kino_store::NOT_SEEN);
        return Ok(unseen.map(|a| a.id));
    }
    let state = svc.agent_state().read(project_id).await?;
    if caller.channel == "desktop" || words(&state).is_none() {
        return Ok(None);
    }
    let known = svc.dashboard_state().approvals(Some(project_id));
    let newest = known
        .into_iter()
        .filter(|a| a.status == kino_store::NOT_SEEN && a.rev == Some(rev));
    Ok(newest
        .max_by_key(|a| a.id[1..].parse::<u64>().unwrap_or(0))
        .map(|a| a.id))
}

/// What a final render's answer says of its approval when nobody was there to give it.
pub(crate) fn approval_line(id: &str) -> String {
    format!(
        "{id} final approval: {}, never approved. Say so in your last message.",
        crate::stops::UNSEEN
    )
}

/// True when every kind of an approval is the final render's own: the one approval a job with
/// nobody there may pass. Deleting, sharing and overwriting files need a person.
pub(crate) fn may_go_on(kinds: &[String]) -> bool {
    !kinds.is_empty() && kinds.iter().all(|kind| kind == kino_store::FINAL_RENDER)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Asked with nobody there, a stop is recorded as not seen; a person's message ends that.
    #[test]
    fn a_stop_goes_on_by_itself_until_a_person_is_there() {
        let mut state = AgentState {
            brief: Some(json!({ "rev": 1, "fields": {} })),
            ..AgentState::default()
        };
        remember(&mut state, "nobody can answer during this run", "C1");
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 15.0;
        let settings = DashboardSettings::default();
        let on = |work| crate::stop_ask::Asked {
            doc: &doc,
            rev: 4,
            work,
            said: None,
            client: None,
            critique: None,
        };
        let asked =
            crate::stop_ask::checkpoint_step(&mut state, &settings, "rough", &on("w1")).unwrap();
        let (gone_on, _) = answer_for(&mut state, &asked, (4, &doc), "w1", None).unwrap();
        assert_eq!(
            gone_on.first_line(),
            "C1 rough: not seen by a person, never approved."
        );
        assert_eq!(state.stops[0]["status"], crate::stops::NO_PERSON_STATUS);

        // An "approve" the agent words itself in such a job is nobody's.
        let mut away = state.clone();
        let asked =
            crate::stop_ask::checkpoint_step(&mut away, &settings, "color", &on("w1")).unwrap();
        let said = json!({ "id": asked.data["id"], "rev": 4, "words": "yes, looks great",
            "read_as": "approve" });
        let answered =
            crate::stop_answer::answer_step(&mut away, &said, (4, Some(&doc)), Some("w1"), None)
                .unwrap();
        assert_eq!(answered.data["read_as"], "no person");
        assert_eq!(away.stops[1]["status"], crate::stops::NO_PERSON_STATUS);
        assert_eq!(away.stops[1]["answer"], "nobody can answer during this run");

        person_is_here(&mut state);
        let asked =
            crate::stop_ask::checkpoint_step(&mut state, &settings, "color", &on("w1")).unwrap();
        assert!(answer_for(&mut state, &asked, (4, &doc), "w1", None).is_none());
        assert_eq!(state.stops[1]["status"], "waiting");
    }
}
