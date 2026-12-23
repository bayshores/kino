//! kino counts the tries at a final render, so the agent does not have to. A finding refused once
//! and still there after a change is said again with another way out. What is only worth a look
//! goes on after one try. When everything left was tried twice, the person is asked whether to
//! export anyway, and the agent goes on with a draft.

use kino_quality::{ALWAYS_RULES, Finding, Level, level_of};
use kino_store::AgentState;
use serde_json::{Value, json};

use crate::approvals::Approved;

/// The approval that lets a final out with what is left. Never "always allow".
pub const EXPORT_ANYWAY: &str = "export-anyway";
const KEPT: &str = "finalTries";
/// Changes that did not clear a finding before the person is asked.
const TRIES: usize = 2;
const MOST_KEPT: usize = 60;

/// The same problem in the same place, whatever the revision.
pub(crate) fn key_of(finding: &Finding, scene_id: &str) -> String {
    let place = finding.item_id.as_deref().or(finding.layer_id.as_deref());
    format!("{}|{}", finding.rule, place.unwrap_or(scene_id))
}

/// How many earlier revisions a final was refused at for this problem.
pub(crate) fn tries(state: &AgentState, key: &str, rev: u64) -> usize {
    let row = state.extra.get(KEPT).and_then(Value::as_array);
    let row = row.and_then(|rows| rows.iter().find(|row| row["key"] == key));
    row.and_then(|row| row["revs"].as_array())
        .map_or(0, |revs| {
            revs.iter()
                .filter(|r| r.as_u64().is_some_and(|r| r < rev))
                .count()
        })
}

pub(crate) fn remember<'a>(state: &mut AgentState, keys: impl Iterator<Item = &'a str>, rev: u64) {
    let mut rows = match state.extra.remove(KEPT) {
        Some(Value::Array(rows)) => rows,
        _ => Vec::new(),
    };
    for key in keys {
        let at = rows.iter().position(|row| row["key"] == key);
        let mut row = at.map_or_else(|| json!({ "key": key, "revs": [] }), |at| rows.remove(at));
        if let Some(revs) = row["revs"].as_array_mut()
            && !revs.contains(&json!(rev))
        {
            revs.push(json!(rev));
            if revs.len() > TRIES + 1 {
                revs.remove(0);
            }
        }
        rows.push(row);
    }
    let over = rows.len().saturating_sub(MOST_KEPT);
    rows.drain(..over);
    state.extra.insert(KEPT.to_string(), Value::Array(rows));
}

pub(crate) struct Judged {
    /// What still stops the final.
    pub stops: Vec<Finding>,
    /// What goes out with it.
    pub left: Vec<Finding>,
    /// Everything that stops it was tried enough: ask the person.
    pub stuck: bool,
}

/// Who may let what is left through: the person's approval of this revision, or their own export.
pub(crate) struct Anyway<'a> {
    pub approved: Option<&'a Approved>,
    pub own: bool,
}

pub(crate) fn judge(
    state: &AgentState,
    anyway: &Anyway<'_>,
    (scene_id, rev): (&str, u64),
    found: Vec<Finding>,
    real: bool,
) -> Judged {
    let seen = anyway
        .approved
        .filter(|a| a.rev == Some(rev))
        .and_then(|a| a.targets.get(EXPORT_ANYWAY));
    let always = |f: &Finding| ALWAYS_RULES.contains(&f.rule.as_str());
    let (left, stops): (Vec<Finding>, Vec<Finding>) = found.into_iter().partition(|f| {
        let key = key_of(f, scene_id);
        let let_out = anyway.own || seen.is_some_and(|keys| keys.contains(&key));
        (level_of(f, real) == Level::Look && tries(state, &key, rev) > 0) || (let_out && !always(f))
    });
    let stuck = !stops.is_empty()
        && stops
            .iter()
            .all(|f| !always(f) && tries(state, &key_of(f, scene_id), rev) >= TRIES);
    Judged { stops, left, stuck }
}

#[cfg(test)]
mod tests {
    use super::*;
    use kino_quality::Severity;

    #[test]
    fn kino_counts_changes_not_calls_and_asks_only_when_nothing_else_is_left() {
        let mut state = AgentState::default();
        let found = |rule: &str| Finding::new(rule, Severity::Error, "msg");
        let judge_at = |state: &AgentState, rev, rules: &[&str], anyway: &Anyway<'_>| {
            let found = rules.iter().map(|rule| found(rule)).collect();
            judge(state, anyway, ("s1", rev), found, true)
        };
        let agent = Anyway {
            approved: None,
            own: false,
        };
        let refuse = |state: &mut AgentState, rev, judged: &Judged| {
            let keys: Vec<String> = judged.stops.iter().map(|f| key_of(f, "s1")).collect();
            remember(state, keys.iter().map(String::as_str), rev);
        };
        let first = judge_at(&state, 1, &["contrast", "type_min"], &agent);
        assert_eq!((first.stops.len(), first.stuck), (2, false));
        refuse(&mut state, 1, &first);
        // The same call again is no try.
        let again = judge_at(&state, 1, &["contrast", "type_min"], &agent);
        assert_eq!((again.stops.len(), again.stuck), (2, false));
        refuse(&mut state, 1, &again);
        let second = judge_at(&state, 2, &["contrast", "type_min"], &agent);
        assert_eq!(second.left[0].rule, "type_min");
        assert_eq!((second.stops.len(), second.stuck), (1, false));
        refuse(&mut state, 2, &second);
        assert!(judge_at(&state, 3, &["contrast"], &agent).stuck);
        // A new problem is the agent's to fix before anyone is asked.
        assert!(!judge_at(&state, 3, &["contrast", "overlap"], &agent).stuck);
        // The person's yes counts for the revision and the problems they saw, never for flashing.
        let mut yes = Approved {
            rev: Some(3),
            ..Approved::default()
        };
        let keys = vec!["contrast|s1".to_string(), "flashing|s1".to_string()];
        yes.targets.insert(EXPORT_ANYWAY.to_string(), keys);
        let person = Anyway {
            approved: Some(&yes),
            own: false,
        };
        let let_out = judge_at(&state, 3, &["contrast", "flashing", "overlap"], &person);
        let stops: Vec<&str> = let_out.stops.iter().map(|f| f.rule.as_str()).collect();
        assert_eq!(stops, ["flashing", "overlap"]);
        assert_eq!(judge_at(&state, 4, &["contrast"], &person).left.len(), 0);
    }
}
