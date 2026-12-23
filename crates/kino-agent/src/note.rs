//! The one shape of a note, and the questions every reader asks of it: is it unread, did the
//! person write it. Notes stay JSON in `AgentState.notes`, so a field this app does not know
//! survives; read them here, not by their words.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// Where a note stands. `new` is an older kino's word for `open`.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoteStatus {
    /// Nobody has read it yet. A note saved without a status is unread too.
    #[default]
    #[serde(alias = "new")]
    Open,
    /// The agent read it and is working on it.
    Seen,
    /// The agent says it is done; the person looks next.
    Addressed,
    Resolved,
    Dismissed,
    Rejected,
    Deleted,
    /// A word this app does not know.
    #[serde(other)]
    Other,
}

/// Who wrote a note.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NoteFrom {
    /// The person, in the app or on the dashboard.
    You,
    #[serde(other)]
    Agent,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Note {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub status: NoteStatus,
    /// Set by kino from the call's channel, never from what the caller says. Older notes have none.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub from: Option<NoteFrom>,
    /// The name to show, as the caller gave it.
    #[serde(default)]
    pub author: Option<String>,
    #[serde(default)]
    pub text: String,
    /// Everything else: the time, area, replies, pins, and what other versions of kino saved.
    #[serde(flatten)]
    pub extra: Map<String, Value>,
}

impl Note {
    /// A saved note, or None when it is not one.
    pub fn read(saved: &Value) -> Option<Self> {
        Self::deserialize(saved).ok()
    }

    pub fn to_value(&self) -> Value {
        json!(self)
    }

    pub fn is_unread(&self) -> bool {
        self.status == NoteStatus::Open
    }

    /// The person wrote it. An older note says so only by its author's name.
    pub fn is_from_person(&self) -> bool {
        match (self.from, self.author.as_deref()) {
            (Some(from), _) => from == NoteFrom::You,
            (None, None) => true,
            (None, Some(name)) => ["you", "desktop"]
                .iter()
                .any(|own| name.trim().eq_ignore_ascii_case(own)),
        }
    }

    /// It was turned down or taken back, so it asks for nothing.
    pub fn is_dropped(&self) -> bool {
        use NoteStatus::{Deleted, Dismissed, Rejected};
        matches!(self.status, Dismissed | Rejected | Deleted)
    }
}

/// True for a saved note nobody has read yet.
pub fn is_unread(saved: &Value) -> bool {
    Note::read(saved).is_some_and(|note| note.is_unread())
}

/// True for a saved note the person wrote and no agent has read: what an agent is told about.
pub fn waits_for_the_agent(saved: &Value) -> bool {
    Note::read(saved).is_some_and(|note| note.is_unread() && note.is_from_person())
}

/// The new note of the person an event brings, or None. The app's notes arrive as `note_added`,
/// the dashboard server's as `note`; an agent's own note is not told back to it.
pub fn new_from_person(event: &Value) -> Option<&Value> {
    let kind = event["type"].as_str()?;
    let note = event.get("note")?;
    (matches!(kind, "note" | "note_added") && waits_for_the_agent(note)).then_some(note)
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_note_of_an_older_kino_still_reads_and_keeps_its_fields() {
        let old = json!({ "id": "N1", "status": "new", "from": "you", "text": "Slower",
            "time": 1.2, "typed": true });
        let note = Note::read(&old).expect("old note");
        assert!(note.is_unread() && note.is_from_person());
        let saved = note.to_value();
        assert_eq!(
            (&saved["status"], &saved["typed"]),
            (&json!("open"), &json!(true))
        );
        // The app's older notes name only their author.
        let by = |author: &str| waits_for_the_agent(&json!({ "text": "x", "author": author }));
        assert!(by("You") && by("Desktop") && !by("Codex"));
        // A word a newer kino may write is not an unread note.
        assert!(!is_unread(&json!({ "text": "x", "status": "parked" })));
    }
}
