//! Checkpoint stop state machine (ask, hold, approve, reject, clear) matching
//! `backend/agent/stops.mjs` and `stops-steps.mjs`.
//!
//! While a project has a waiting stop (or the workspace has an active hold), non-read edits are
//! blocked until the person answers or the caller explicitly passes `force_stop` / `allow_held`.

use chrono::Utc;
use kino_schema::Document;
use kino_store::{AgentState, HoldState};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::types::{AgentError, CallerContext};

/// Checkpoint kind matching kino's creative direction milestones.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StopKind {
    Board,
    Rough,
    Color,
    Sound,
    Final,
    Custom,
}

impl StopKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Board => "board",
            Self::Rough => "rough",
            Self::Color => "color",
            Self::Sound => "sound",
            Self::Final => "final",
            Self::Custom => "custom",
        }
    }

    pub fn parse(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "board" | "storyboard" => Self::Board,
            "rough" | "roughcut" | "rough-cut" => Self::Rough,
            "color" | "grade" => Self::Color,
            "sound" | "audio" | "mix" => Self::Sound,
            "final" | "export" | "render" => Self::Final,
            _ => Self::Custom,
        }
    }
}

/// Lifecycle state of one checkpoint stop record.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StopStatus {
    Waiting,
    Approved,
    ApprovedWithNotes,
    Rejected,
    Cleared,
}

impl StopStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Approved => "approved",
            Self::ApprovedWithNotes => "approved_with_notes",
            Self::Rejected => "rejected",
            Self::Cleared => "cleared",
        }
    }

    pub fn is_open(self) -> bool {
        matches!(self, Self::Waiting)
    }

    pub fn is_passing(self) -> bool {
        matches!(self, Self::Approved | Self::ApprovedWithNotes)
    }
}

/// Decision passed when answering a waiting stop.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StopDecision {
    Approve,
    ApproveWithNotes,
    Reject,
}

impl StopDecision {
    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "approve" | "approved" | "allow" | "yes" | "ok" => Some(Self::Approve),
            "approve_with_notes" | "approve with notes" | "approve-with-notes" => {
                Some(Self::ApproveWithNotes)
            }
            "reject" | "rejected" | "deny" | "no" | "redo" => Some(Self::Reject),
            _ => None,
        }
    }
}

/// Persisted checkpoint stop record stored inside `AgentState.stops`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct StopRecord {
    pub id: String,
    pub kind: StopKind,
    pub status: StopStatus,
    pub question: String,
    pub asked_at: String,
    pub rev: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub work_print: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answered_at: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub answer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub via: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
}

/// Compute a compact fingerprint of a document's structure so stale stops can detect work changes.
pub fn work_print(doc: &Document) -> String {
    let summary = json!({
        "scenes": doc.scenes.iter().map(|s| json!({
            "id": s.id,
            "duration": s.duration,
            "layers": s.layers.len(),
        })).collect::<Vec<_>>(),
        "boardRev": doc.board.as_ref().map(|b| b.rev),
    });
    let mut hasher = Sha256::new();
    hasher.update(summary.to_string().as_bytes());
    let hex = format!("{:x}", hasher.finalize());
    hex[..16].to_string()
}

/// Parse all `StopRecord` entries currently stored in `state.stops`.
pub fn parse_stops(state: &AgentState) -> Vec<StopRecord> {
    state
        .stops
        .iter()
        .filter_map(|v| serde_json::from_value::<StopRecord>(v.clone()).ok())
        .collect()
}

/// Return the currently waiting stop on `state`, if any.
pub fn waiting_stop(state: &AgentState) -> Option<StopRecord> {
    parse_stops(state)
        .into_iter()
        .rev()
        .find(|s| s.status.is_open())
}

/// Return all open (waiting) stops in chronological order.
pub fn open_stops(state: &AgentState) -> Vec<StopRecord> {
    parse_stops(state)
        .into_iter()
        .filter(|s| s.status.is_open())
        .collect()
}

/// Open a new waiting checkpoint stop on `state` and return the created record.
pub fn ask_stop(
    state: &mut AgentState,
    kind: StopKind,
    question: impl Into<String>,
    rev: u64,
    work_fingerprint: Option<String>,
) -> StopRecord {
    let id_num = state.next_stop.max(1);
    state.next_stop = id_num + 1;
    let record = StopRecord {
        id: format!("C{id_num}"),
        kind,
        status: StopStatus::Waiting,
        question: question.into(),
        asked_at: Utc::now().to_rfc3339(),
        rev,
        work_print: work_fingerprint,
        answered_at: None,
        answer: None,
        via: None,
        reason: None,
    };
    if let Ok(val) = serde_json::to_value(&record) {
        state.stops.push(val);
        if state.stops.len() > kino_store::MAX_STOPS {
            let excess = state.stops.len() - kino_store::MAX_STOPS;
            state.stops.drain(0..excess);
        }
    }
    record
}

/// Answer a waiting stop by ID (or the latest waiting stop when `id` is `None`).
pub fn answer_stop(
    state: &mut AgentState,
    id: Option<&str>,
    decision: StopDecision,
    words: Option<&str>,
    via: &str,
) -> Result<StopRecord, AgentError> {
    let target_idx = match id {
        Some(target) => state.stops.iter().rposition(|v| {
            v.get("id")
                .and_then(Value::as_str)
                .is_some_and(|s| s.eq_ignore_ascii_case(target.trim()))
        }),
        None => state.stops.iter().rposition(|v| {
            v.get("status")
                .and_then(Value::as_str)
                .is_some_and(|s| s == "waiting")
        }),
    };

    let idx = target_idx.ok_or_else(|| {
        AgentError::NotFound(match id {
            Some(target) => format!("No stop \"{target}\" found."),
            None => "No waiting stop to answer.".to_string(),
        })
    })?;

    let mut record: StopRecord = serde_json::from_value(state.stops[idx].clone())
        .map_err(|e| AgentError::Internal(format!("Corrupt stop record: {e}")))?;

    if !record.status.is_open() {
        return Err(AgentError::InvalidInput(format!(
            "Stop {} is already {}.",
            record.id,
            record.status.as_str()
        )));
    }

    record.status = match decision {
        StopDecision::Approve => StopStatus::Approved,
        StopDecision::ApproveWithNotes => StopStatus::ApprovedWithNotes,
        StopDecision::Reject => StopStatus::Rejected,
    };
    record.answered_at = Some(Utc::now().to_rfc3339());
    record.answer = words
        .map(|w| w.trim().to_string())
        .filter(|w| !w.is_empty());
    record.via = Some(via.to_string());

    state.stops[idx] = serde_json::to_value(&record)
        .map_err(|e| AgentError::Internal(format!("Failed to serialize stop: {e}")))?;
    Ok(record)
}

/// Clear one waiting stop (by ID) or all waiting stops when `id` is `None`.
pub fn clear_stop(
    state: &mut AgentState,
    id: Option<&str>,
    reason: Option<&str>,
) -> Vec<StopRecord> {
    let now = Utc::now().to_rfc3339();
    let mut cleared = Vec::new();
    for entry in &mut state.stops {
        let Ok(mut record) = serde_json::from_value::<StopRecord>(entry.clone()) else {
            continue;
        };
        if !record.status.is_open() {
            continue;
        }
        if let Some(target) = id
            && !record.id.eq_ignore_ascii_case(target.trim())
        {
            continue;
        }
        record.status = StopStatus::Cleared;
        record.answered_at = Some(now.clone());
        record.reason = reason
            .map(|r| r.trim().to_string())
            .filter(|r| !r.is_empty());
        if let Ok(val) = serde_json::to_value(&record) {
            *entry = val;
        }
        cleared.push(record);
    }
    cleared
}

/// Enforce workspace hold and project checkpoint stop gates before a mutating operation.
pub fn check_write_gate(
    state: &AgentState,
    hold: &HoldState,
    caller: &CallerContext,
) -> Result<(), AgentError> {
    if hold.on && !caller.allow_held {
        let note = if hold.note.trim().is_empty() {
            String::new()
        } else {
            format!(" Note: {}", hold.note.trim())
        };
        return Err(AgentError::Held(format!(
            "Agent writes are held by the person.{note} Read-only verbs (status, inspect, check) still work."
        )));
    }
    if !caller.force_stop
        && let Some(stop) = waiting_stop(state)
    {
        return Err(AgentError::Stopped(format!(
            "Waiting on checkpoint stop {} ({}): \"{}\". Wait for the person to approve or clear it before editing.",
            stop.id,
            stop.kind.as_str(),
            stop.question
        )));
    }
    Ok(())
}

/// Compact one-line summary of active or recent stops for `status`.
pub fn stops_summary(state: &AgentState) -> Option<String> {
    if let Some(stop) = waiting_stop(state) {
        return Some(format!(
            "STOP {}: waiting on {} ({})",
            stop.id,
            stop.kind.as_str(),
            stop.question
        ));
    }
    let stops = parse_stops(state);
    let approved: Vec<&str> = stops
        .iter()
        .filter(|s| s.status.is_passing())
        .map(|s| s.kind.as_str())
        .collect();
    if approved.is_empty() {
        None
    } else {
        Some(format!("stops passed: {}", approved.join(", ")))
    }
}
