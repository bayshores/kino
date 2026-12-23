//! One shape for every answer that stops something. Whatever refused, asked or paused, the answer's
//! `signal` says how serious it is (`level`), whose turn it is (`waiting_for`) and whether the agent
//! can go on meanwhile (`can_continue`, `meanwhile`). The app reads the same object.

use std::path::Path;

use serde_json::{Value, json};

use crate::types::ToolResponse;

struct Signal {
    /// `fix`: the agent changes something and sends it again. `ask`: a person answers.
    /// `blocked`: a person said no, or this Mac cannot do it.
    level: &'static str,
    waiting_for: &'static str,
    can_continue: bool,
    meanwhile: &'static str,
}

/// What an answer's code or status means; `None` for one that stops nothing.
fn read(code: &str) -> Option<Signal> {
    let signal = |level, waiting_for, can_continue, meanwhile| {
        Some(Signal {
            level,
            waiting_for,
            can_continue,
            meanwhile,
        })
    };
    match code {
        "awaiting_approval" => signal(
            "ask",
            "person",
            true,
            "only this call waits: go on with everything else in this video",
        ),
        "waiting_for_you" | "waiting" => signal(
            "ask",
            "person",
            false,
            "edits to this video wait; status, look, check, library and other videos work",
        ),
        "held" => signal(
            "ask",
            "person",
            false,
            "the person paused every change; status, look, check and library work",
        ),
        "yours" => signal(
            "ask",
            "person",
            true,
            "only the person can do this: go on with everything else",
        ),
        "denied" => signal(
            "blocked",
            "nobody",
            true,
            "the person said no: do not send it again, go on without it",
        ),
        "unavailable" | "offline" | "tool_missing" => signal(
            "blocked",
            "nobody",
            true,
            "it does not work here now: go on without it",
        ),
        "check_failed" | "reference_needed" => {
            signal("fix", "agent", true, "a draft render works now")
        }
        _ => signal("fix", "agent", true, "send it again, changed"),
    }
}

/// Puts the signal on an answer that stops something. What waits for a person, or was turned down,
/// says so in the text too, above its `next:` line.
pub fn attach(answer: &mut ToolResponse) {
    let status = answer.data["status"].as_str().unwrap_or_default();
    let code = match (&answer.error_code, status) {
        (Some(code), _) => code.clone(),
        (None, "awaiting_approval" | "waiting_for_you") => status.to_string(),
        _ => return,
    };
    let Some(signal) = read(&code) else {
        return;
    };
    let Some(data) = answer.data.as_object_mut() else {
        return;
    };
    if data.contains_key("signal") {
        return;
    }
    data.insert(
        "signal".to_string(),
        json!({
            "level": signal.level, "code": code, "waiting_for": signal.waiting_for,
            "can_continue": signal.can_continue, "meanwhile": signal.meanwhile,
        }),
    );
    if signal.level == "fix" && code != "check_failed" {
        return;
    }
    let line = format!(
        "{} · waiting for: {} · can you go on: {} ({})",
        signal.level,
        signal.waiting_for,
        if signal.can_continue { "yes" } else { "no" },
        signal.meanwhile
    );
    let next = answer.text.rfind("\nnext: ");
    match next.filter(|at| !answer.text[at + 1..].contains('\n')) {
        Some(at) => answer.text.insert_str(at, &format!("\n{line}")),
        None => answer.text.push_str(&format!("\n{line}")),
    }
}

/// The file's name first, as that is what a person looks for, then its folder.
pub(crate) fn replace_words(file: &Path, home: Option<&Path>) -> String {
    let name = file.file_name().unwrap_or_default().to_string_lossy();
    let folder = file.parent().unwrap_or(file);
    let folder = match home.and_then(|home| folder.strip_prefix(home).ok()) {
        Some(inside) => Path::new("~").join(inside),
        None => folder.to_path_buf(),
    };
    let folder = folder.display().to_string();
    let folder = folder.trim_end_matches('/');
    format!("Replace the file \"{name}\"? It is in {folder}")
}

/// The question a person can answer where the agent runs: the words, and the calls kino itself makes
/// for each answer (never the agent).
pub fn question(words: &str, allow: Value, refuse: Option<Value>, waits: Value) -> Value {
    // What is asked stands on its own line, above its details.
    let words = words.replacen("? ", "?\n", 1);
    json!({ "words": words, "allow": allow, "refuse": refuse, "waits": waits })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_question_names_the_file_before_its_folder() {
        let home = Some(Path::new("/Users/sam"));
        let words = |file: &str| {
            let said = replace_words(Path::new(file), home);
            question(&said, Value::Null, None, Value::Null)["words"].clone()
        };
        assert_eq!(
            words("/Users/sam/Movies/keep.mp4"),
            "Replace the file \"keep.mp4\"?\nIt is in ~/Movies"
        );
        assert_eq!(
            words("/Volumes/Work/keep.mp4"),
            "Replace the file \"keep.mp4\"?\nIt is in /Volumes/Work"
        );
        assert_eq!(
            words("/Users/sam/keep.mp4"),
            "Replace the file \"keep.mp4\"?\nIt is in ~"
        );
    }

    #[test]
    fn an_answer_that_stops_something_says_whose_turn_it_is_above_its_next_line() {
        let mut asked = ToolResponse::ok(
            json!({ "status": "awaiting_approval" }),
            "awaiting_approval Q1: delete\nnext: status {}",
        );
        attach(&mut asked);
        attach(&mut asked);
        assert_eq!(asked.data["signal"]["level"], "ask");
        assert_eq!(asked.data["signal"]["can_continue"], true);
        assert_eq!(asked.text.matches("waiting for: person").count(), 1);
        assert!(asked.text.ends_with("\nnext: status {}"), "{}", asked.text);
        let mut held = ToolResponse::error("held", "Paused.");
        attach(&mut held);
        assert_eq!(held.data["signal"]["can_continue"], false);
        let mut fine = ToolResponse::ok(json!({}), "Saved.");
        attach(&mut fine);
        assert!(fine.data.get("signal").is_none());
        assert_eq!(fine.text, "Saved.");
    }
}
