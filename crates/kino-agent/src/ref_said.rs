//! The line a footage scan of a video without captions adds from the project's studied
//! references (the original's referenceSaid in footage-finder/actions.mjs, with saidWords,
//! offeredLine and heardLinesOnce from inspire.mjs and the line order of search.mjs knownEdits):
//! a line one of them says, offered as a ready `said:` scan call.

use serde_json::Value;

use crate::{AgentService, CallerContext, ToolResponse};

/// Lines kept from each reference (HEARD_LINES_SHOWN).
const LINES_SHOWN: usize = 4;
/// Words a said: takes from a line at most (HEARD_SAID_WORDS).
const SAID_WORDS: usize = 6;

/// One heard line of a reference, each text once with how often it was heard.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct HeardLine {
    pub id: String,
    pub at: f64,
    pub text: String,
    pub times: usize,
}

/// Lowercase words of letters and numbers, single spaces between (heardKey).
fn heard_key(text: &str) -> String {
    let mut key = String::new();
    let mut gap = false;
    for c in text.to_lowercase().chars() {
        if c.is_alphanumeric() {
            if gap && !key.is_empty() {
                key.push(' ');
            }
            gap = false;
            key.push(c);
        } else {
            gap = true;
        }
    }
    key
}

/// A reference's heard lines, each text once, in the order first heard (heardLinesOnce).
pub(crate) fn heard_lines_once(id: &str, lines: &[Value]) -> Vec<HeardLine> {
    let mut once: Vec<(String, HeardLine)> = Vec::new();
    for line in lines {
        let Some(text) = line
            .get("text")
            .and_then(Value::as_str)
            .filter(|t| !t.is_empty())
        else {
            continue;
        };
        let key = heard_key(text);
        if let Some((_, kept)) = once.iter_mut().find(|(k, _)| *k == key) {
            kept.times += 1;
            continue;
        }
        let at = line.get("at").and_then(Value::as_f64).unwrap_or(f64::NAN);
        once.push((
            key,
            HeardLine {
                id: id.to_string(),
                at,
                text: text.to_string(),
                times: 1,
            },
        ));
    }
    once.into_iter().map(|(_, line)| line).collect()
}

/// A line that repeats three words or more inside itself (loops).
fn loops(text: &str) -> bool {
    let key = heard_key(text);
    let words: Vec<&str> = key.split(' ').collect();
    let mut seen = std::collections::HashSet::new();
    words.windows(3).any(|three| !seen.insert(three.join(" ")))
}

/// How many pieces JavaScript's `text.split(/\s+/)` gives.
fn js_split_count(text: &str) -> usize {
    let words = text.split_whitespace().count();
    let lead = text.starts_with(char::is_whitespace) as usize;
    let trail = text.ends_with(char::is_whitespace) as usize;
    if words == 0 {
        // "" splits into [""]; all-space text into ["", ""].
        return if text.is_empty() { 1 } else { 2 };
    }
    words + lead + trail
}

/// The words a said: takes from a line: its first clause of 3 words or more, at most six words,
/// no ending punctuation (saidWords).
pub(crate) fn said_words(text: &str) -> String {
    let swapped = text.replace('"', "'");
    let words: Vec<&str> = swapped.split_whitespace().take(SAID_WORDS).collect();
    let ends_clause = |w: &str| w.ends_with([',', ';', ':', '.', '!', '?']);
    let stop = words
        .iter()
        .enumerate()
        .position(|(i, w)| i >= 2 && ends_clause(w));
    let kept = match stop {
        Some(at) => &words[..=at],
        None => &words[..],
    };
    kept.join(" ")
        .trim_end_matches(|c: char| c.is_whitespace() || ",;:.!?".contains(c))
        .to_string()
}

/// The first line said once, of three words or more and not looping (offeredLine).
pub(crate) fn offered_line(lines: &[HeardLine]) -> Option<&HeardLine> {
    lines
        .iter()
        .find(|line| line.times == 1 && js_split_count(&line.text) >= 3 && !loops(&line.text))
}

/// `A line your reference <id> says at <at> s (a voice or the song): library {...}`.
pub(crate) fn reference_said(code: &str, lines: &[HeardLine]) -> Option<String> {
    let line = offered_line(lines)?;
    let call = format!(
        "library {{\"topic\":\"footage\",\"scan\":{},\"said\":{}}}",
        Value::from(code),
        Value::from(said_words(&line.text))
    );
    Some(format!(
        "A line your reference {} says at {:.1} s (a voice or the song): {call}",
        line.id, line.at
    ))
}

/// The project's measured references' heard lines: its video searches' results and saved
/// references, the saved ones first, at most 4 lines each (knownEdits over projectView).
async fn project_lines(svc: &AgentService, project_id: &str) -> Vec<HeardLine> {
    let Ok(state) = svc.agent_state().read(project_id).await else {
        return Vec::new();
    };
    let saved = crate::references::saved_refs(&state).saved;
    let mut ids: Vec<String> = Vec::new();
    let searched = state
        .extra
        .get("refSearches")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|search| search.get("kind").and_then(Value::as_str) != Some("sounds"))
        .flat_map(|search| {
            search
                .get("ids")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
        })
        .filter_map(Value::as_str);
    for id in searched.chain(saved.iter().map(String::as_str)) {
        if !ids.iter().any(|kept| kept == id) {
            ids.push(id.to_string());
        }
    }
    // Saved first, each group in its own order (a stable sort).
    ids.sort_by_key(|id| !saved.contains(id));
    let data_dir = &svc.config().data_dir;
    let mut lines = Vec::new();
    for id in ids {
        let Some(record) = crate::references::read_record(data_dir, &id) else {
            continue;
        };
        let Some(heard) = record
            .heard
            .as_ref()
            .and_then(|h| h.get("lines"))
            .and_then(Value::as_array)
            .filter(|l| !l.is_empty())
        else {
            continue;
        };
        lines.extend(heard_lines_once(&id, heard).into_iter().take(LINES_SHOWN));
    }
    lines
}

/// After a scan's "No captions on this video." line, the line one of the project's references
/// says, as a ready said: call. Nothing changes when the answer has no such line.
pub(crate) async fn add_to_scan(
    svc: &AgentService,
    input: &Value,
    caller: &CallerContext,
    response: &mut ToolResponse,
) {
    let hint = format!(
        "No captions on this video. {}",
        crate::footage_spoken::LISTEN_HINT
    );
    let Some(code) = response.data.get("code").and_then(Value::as_str) else {
        return;
    };
    if !response.text.lines().any(|line| line == hint) {
        return;
    }
    let Ok(project_id) = crate::look::resolve_project_id(svc, input, caller) else {
        return;
    };
    let lines = project_lines(svc, &project_id).await;
    let Some(said) = reference_said(code, &lines) else {
        return;
    };
    let text: Vec<String> = response
        .text
        .lines()
        .flat_map(|line| {
            let mut out = vec![line.to_string()];
            if line == hint {
                out.push(said.clone());
            }
            out
        })
        .collect();
    response.text = text.join("\n");
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn a_reference_line_is_offered_once_said_and_cut_to_its_first_clause() {
        let lines = heard_lines_once(
            "yt:abc",
            &[
                json!({ "at": 1.0, "text": "Oh yeah!" }),
                json!({ "at": 2.0, "text": "in love with you, in love with you" }),
                json!({ "at": 3.0, "text": "I'm the hook here" }),
                json!({ "at": 9.0, "text": "I'm the HOOK, here." }),
                json!({ "at": 12.34, "text": "We \"never\" stop, not tonight or ever again ok" }),
            ],
        );
        assert_eq!(lines[2].times, 2);
        assert_eq!(
            said_words("We 'never' stop, not tonight"),
            "We 'never' stop"
        );
        assert_eq!(
            said_words("Go, go now please and then more"),
            "Go, go now please and then"
        );
        assert_eq!(
            reference_said("F2", &lines).as_deref(),
            Some(
                "A line your reference yt:abc says at 12.3 s (a voice or the song): library \
                 {\"topic\":\"footage\",\"scan\":\"F2\",\"said\":\"We 'never' stop\"}"
            )
        );
    }
}
