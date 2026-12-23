//! Checkpoint stop state machine (ask, hold, approve, reject, clear).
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
    /// Closed without an answer: the work it showed moved on, or the video has no such stop now.
    Lapsed,
    /// Passed by the person's settings or the brief's controls ([`settle_waiting`]).
    Allowed,
    /// Passed because the task says nobody can answer: no person saw it, so it is never approved.
    NoPerson,
}

impl StopStatus {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Approved => "approved",
            Self::ApprovedWithNotes => "approved_with_notes",
            Self::Rejected => "rejected",
            Self::Cleared => "cleared",
            Self::Lapsed => "lapsed",
            Self::Allowed => "allowed",
            Self::NoPerson => NO_PERSON_STATUS,
        }
    }

    pub fn is_open(self) -> bool {
        matches!(self, Self::Waiting)
    }

    pub fn is_passing(self) -> bool {
        matches!(
            self,
            Self::Approved | Self::ApprovedWithNotes | Self::Allowed | Self::NoPerson
        )
    }
}

/// The stored status of a stop no person saw.
pub(crate) const NO_PERSON_STATUS: &str = "no_person";
/// How such a stop reads in every answer.
pub(crate) const UNSEEN: &str = "not seen by a person";

/// The stops of this video that went on without a person: the latest round of each kind, as
/// "board (C1)".
pub(crate) fn unseen_stops(state: &AgentState) -> Vec<String> {
    crate::order::STOP_KINDS
        .iter()
        .filter_map(|kind| {
            let round = state
                .stops
                .iter()
                .rev()
                .find(|round| round["kind"] == *kind)?;
            (round["status"] == NO_PERSON_STATUS)
                .then(|| format!("{kind} ({})", round["id"].as_str().unwrap_or("")))
        })
        .collect()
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

/// A compact fingerprint of everything that shows or sounds, so a passed or waiting stop can tell
/// that the work changed. A new name, the credits list and check waivers do not count.
pub fn work_print(doc: &Document) -> String {
    let work = (
        (&doc.scenes, doc.version, &doc.fps, doc.shutter_angle),
        (&doc.video_type, &doc.rhythm, &doc.cues, &doc.clip_links),
        (&doc.brands, doc.board.as_ref().map(|b| b.rev)),
        (&doc.data_lists, &doc.code_pieces),
    );
    let mut hasher = Sha256::new();
    // Streamed into the hash, so no second copy of the project is made. It cannot fail: a hasher
    // takes every byte and the document saves as JSON.
    let _ = serde_json::to_writer(&mut hasher, &work);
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

/// Who said a stop may go on without the person (a round's `allowedBy`): Auto mode, never the
/// person's own rule for that stop.
pub(crate) const BY_AUTO: &str = "auto";

/// Resolves the effective rule for one stop kind from brief controls or user settings:
/// skip-under length in seconds (`None`: never
/// skipped), whether the stop is allowed without the person, and who said so.
pub(crate) fn stop_rule(
    state: &AgentState,
    settings: &kino_schema::DashboardSettings,
    kind: &str,
) -> (Option<u64>, bool, &'static str) {
    let controls = state.brief.as_ref().map(|brief| &brief["controls"]);
    let limits = &settings.limits;
    let set_under = match kind {
        "board" => Some(limits.skip_board_under),
        "rough" => Some(limits.skip_rough_under),
        "color" => Some(limits.skip_color_under),
        "sound" => Some(limits.skip_sound_under),
        _ => None,
    };
    let skip_under = controls
        .and_then(|c| c["skipUnder"][kind].as_u64())
        .or(set_under);
    match controls.and_then(|c| c["stops"][kind].as_str()) {
        Some(value) if !value.is_empty() => (skip_under, value == "go", "controls"),
        _ => {
            let key = format!("checkpoint-{kind}");
            let allowed = settings.policy_for(&key) == kino_schema::ApprovalPolicy::Allow;
            let by = if settings.allowed_by_auto(&key) {
                BY_AUTO
            } else {
                "settings"
            };
            (skip_under, allowed, by)
        }
    }
}

/// True when this stop never waits for the person: the brief's controls or a saved rule allow
/// it, or Auto mode does and nothing in its ask is theirs alone to answer.
pub(crate) fn goes_on_alone(
    state: &AgentState,
    settings: &kino_schema::DashboardSettings,
    kind: &str,
) -> bool {
    let (_, allowed, by) = stop_rule(state, settings, kind);
    allowed && (by != BY_AUTO || !for_the_person(state, kind))
}

/// Returns true when a stop's ask contains items only the user can answer: the
/// treatments to pick (until one is picked) and, on the storyboard, the bans the agent guessed.
pub(crate) fn for_the_person(state: &AgentState, kind: &str) -> bool {
    let Some(brief) = state.brief.as_ref() else {
        return false;
    };
    let truthy = |value: &Value| !matches!(value, Value::Null | Value::Bool(false));
    let just_start = brief["noPlayback"]["reason"]
        .as_str()
        .is_some_and(|reason| reason.to_lowercase().contains("just start"));
    let pick_open = truthy(&brief["treatments"]["list"])
        && !truthy(&brief["treatments"]["picked"])
        && !just_start;
    if pick_open {
        return true;
    }
    if kind != "board" {
        return false;
    }
    static NONE_SAID: std::sync::LazyLock<regex_lite::Regex> =
        std::sync::LazyLock::new(|| regex_lite::Regex::new(r"(?i)^\s*none( said)?\W*$").unwrap());
    let never = &brief["fields"]["never"];
    let guessed_never = never["text"]
        .as_str()
        .is_some_and(|text| !text.is_empty() && !NONE_SAID.is_match(text))
        && never["by"] != "you";
    let guessed_avoids = crate::check_facts::style_context(&brief["style"])
        .is_some_and(|style| !style.avoids_by_you && !style.avoids.is_empty());
    guessed_never || guessed_avoids
}

/// Closes the waiting round when it no longer stands for what the person would answer, and
/// returns it (else `None`): if the project moved on from the work it
/// showed (`work` is the project's workPrint now, so Trash and back or a new name do not count),
/// or the video has no such stop now (shorter than the skip-under length): lapsed; or the brief's
/// controls or the person's settings now allow it and nothing in its ask is theirs alone to
/// answer: allowed (a storyboard round freezes the board it showed). Without `doc`, only the
/// work is compared. Runs before an answer is recorded and before a stop blocks a write.
pub(crate) fn settle_waiting(
    state: &mut AgentState,
    settings: &kino_schema::DashboardSettings,
    doc: Option<&Document>,
    rev: u64,
    work: Option<&str>,
) -> Option<Value> {
    let index = state
        .stops
        .iter()
        .rposition(|round| round["status"] == "waiting")?;
    let round = state.stops[index].clone();
    let kind = round["kind"].as_str().unwrap_or("").to_string();
    let (skip_under, allowed, by) = stop_rule(state, settings, &kind);
    let seconds = doc.map(|doc| {
        doc.scenes
            .iter()
            .map(|scene| scene.duration)
            .fold(0.0, f64::max)
    });
    let skipped = match (seconds, skip_under) {
        (Some(seconds), Some(under)) if seconds < under as f64 => Some(format!("under {under} s")),
        _ => None,
    };
    let round_work = round["work"]
        .as_str()
        .or_else(|| round["workPrint"].as_str());
    // A round asked without a revision (the notes stop action) has nothing to compare.
    let moved = round["rev"].as_u64().is_some_and(|asked| asked != rev)
        && !(work.is_some() && round_work == work);
    let at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let id = round["id"].as_str().unwrap_or("").to_string();
    if moved || skipped.is_some() {
        let stored = &mut state.stops[index];
        stored["status"] = json!("lapsed");
        stored["lapsedAt"] = json!(at);
        stored["lapsedRev"] = json!(rev);
        if let Some(why) = skipped {
            stored["lapsedFor"] = json!(why);
        }
    } else {
        // Allowed only with the project read (a board freezes it) and nothing theirs to answer.
        let doc = doc.filter(|_| allowed && !for_the_person(state, &kind))?;
        let stored = &mut state.stops[index];
        stored["status"] = json!("allowed");
        stored["allowedBy"] = json!(by);
        stored["allowedAt"] = json!(at);
        if by == "controls" {
            let quote = state
                .brief
                .as_ref()
                .and_then(|brief| brief["controls"]["quote"].as_str())
                .unwrap_or("")
                .to_string();
            state.inbox.push(json!({
                "id": format!("inbox-{}", Utc::now().timestamp_millis()),
                "kind": "stops",
                "text": format!("{id} {kind} goes on: the brief's controls say go (\"{quote}\")."),
                "at": at,
            }));
        }
        if by == BY_AUTO {
            // An agent that waits for this stop (notes wait) reads this line and goes on.
            state.inbox.push(json!({
                "id": format!("inbox-{}", Utc::now().timestamp_millis()),
                "kind": "stop",
                "stopId": id,
                "text": format!("{id} {kind} goes on: Auto mode is on, the person did not look at it. Go on."),
                "at": at,
            }));
        }
        if kind == "board" {
            crate::board::freeze_board(state, doc, &id, frozen_by(by));
        }
    }
    Some(state.stops[index].clone())
}

/// Who a frozen board says passed it, for a stop the person did not answer.
pub(crate) fn frozen_by(by: &str) -> &'static str {
    if by == BY_AUTO { BY_AUTO } else { "settings" }
}

/// A stop as the dashboard names it: "rough cut", "color pass".
pub(crate) fn label_of(kind: &str) -> &str {
    match kind {
        "board" => "storyboard",
        "rough" => "rough cut",
        "color" => "color pass",
        "sound" => "sound pass",
        "critique" => "critic's open lines",
        other => other,
    }
}

/// How a round the person can no longer answer passed, in their words (answeredFor).
fn answered_for(round: &Value) -> String {
    if round["status"] == NO_PERSON_STATUS {
        return UNSEEN.to_string();
    }
    if round["status"] == "allowed" {
        return match round["allowedBy"].as_str() {
            Some("chat") => "allowed by \"stop asking\"".to_string(),
            Some("same-work") => {
                format!("answered with {}", round["covers"].as_str().unwrap_or(""))
            }
            Some(BY_AUTO) => "allowed by Auto mode".to_string(),
            _ => "allowed by your settings".to_string(),
        };
    }
    let read = round["readAs"]
        .as_str()
        .or_else(|| round["answer"]["read_as"].as_str())
        .unwrap_or(match round["status"].as_str() {
            Some("approved_with_notes") => "approve with notes",
            Some("rejected") => "redo",
            _ => "approve",
        });
    let via = round["via"]
        .as_str()
        .or_else(|| round["answer"]["via"].as_str());
    let place = if matches!(via, Some("dashboard" | "desktop")) {
        "on the dashboard"
    } else {
        "in chat"
    };
    format!("{read}, {place}")
}

/// Why a round the person answers on the dashboard no longer waits, in the original's words
/// (dashboardAnswerStep's not_waiting refusals), or None while it still waits.
fn no_longer_waits(round: &Value, rev: u64) -> Option<String> {
    let id = round["id"].as_str().unwrap_or("");
    let label = label_of(round["kind"].as_str().unwrap_or(""));
    let status = round["status"].as_str().unwrap_or("");
    Some(match status {
        "waiting" | "open" => return None,
        "allowed" if round["allowedBy"] == "settings" => {
            format!("{id} no longer waits: your settings allow the {label} now.")
        }
        "allowed" if round["allowedBy"] == BY_AUTO => {
            format!("{id} no longer waits: Auto mode let the {label} go on.")
        }
        "lapsed" if round["lapsedBy"].is_string() => format!(
            "{id} no longer waits: you reopened {}. The agent asks again.",
            round["lapsedBy"].as_str().unwrap_or("")
        ),
        "lapsed" if round["lapsedFor"].is_string() => format!(
            "{id} no longer waits: this video has no {label} stop now ({}).",
            round["lapsedFor"].as_str().unwrap_or("")
        ),
        "lapsed" => format!(
            "{id} no longer waits: the work changed after it was asked (rev {}, now rev {rev}). The agent asks again.",
            round["rev"].as_u64().unwrap_or(0)
        ),
        "reopened" => format!("{id} was reopened: the agent asks again with a new id."),
        _ => format!(
            "{id} no longer waits: it is already answered ({}).",
            answered_for(round)
        ),
    })
}

/// `settle_waiting` before the person's own answer is recorded: in Auto mode too their answer
/// decides, so Auto does not pass the stop first. A stop that lapsed, or that a saved rule or the
/// brief's controls allow, still closes.
pub(crate) fn settle_before_answer(
    state: &mut AgentState,
    settings: &kino_schema::DashboardSettings,
    doc: Option<&Document>,
    rev: u64,
    work: Option<&str>,
) {
    let settings = kino_schema::DashboardSettings {
        approval_mode: kino_schema::ApprovalMode::Ask,
        ..settings.clone()
    };
    settle_waiting(state, &settings, doc, rev, work);
}

/// The project as a dashboard answer reads it: the document, its revision and its workPrint.
pub struct AnsweredOn<'a> {
    pub doc: Option<&'a Document>,
    pub rev: u64,
    pub work: Option<&'a str>,
}

/// Records the user's dashboard answer to waiting stop `id`: settles the waiting round first
/// (`settle_before_answer`), refusing if it is no longer waiting. Otherwise records the answer, a board
/// answer freezes or keeps the board (by "dashboard") and names the shots the note names, and the
/// agent hears it in its inbox.
pub fn dashboard_answer(
    state: &mut AgentState,
    settings: &kino_schema::DashboardSettings,
    on: &AnsweredOn<'_>,
    id: &str,
    decision: StopDecision,
    words: Option<&str>,
) -> Result<StopRecord, String> {
    crate::nobody::person_is_here(state);
    settle_before_answer(state, settings, on.doc, on.rev, on.work);
    let Some(index) = state.stops.iter().position(|round| {
        round["id"]
            .as_str()
            .is_some_and(|sid| sid.eq_ignore_ascii_case(id))
    }) else {
        return Err(format!("kino never asked {id} in this project."));
    };
    let round = state.stops[index].clone();
    if let Some(why) = no_longer_waits(&round, on.rev) {
        return Err(why);
    }
    let record =
        answer_stop(state, Some(id), decision, words, "desktop").map_err(|e| e.to_string())?;
    let (read_as, kind) = (
        match decision {
            StopDecision::Approve => "approve",
            StopDecision::ApproveWithNotes => "approve with notes",
            StopDecision::Reject => "redo",
        },
        record.kind.as_str().to_string(),
    );
    let words = record.answer.clone().unwrap_or_default();
    let shown = if kind == "board" {
        crate::board::shown_ids(&round, on.doc)
    } else {
        Vec::new()
    };
    let named = if read_as == "approve" {
        Vec::new()
    } else {
        crate::board::named_shots(&words, &shown)
    };
    if !named.is_empty() {
        state.stops[index]["named"] = json!(named);
    }
    if kind == "board"
        && let Some(doc) = on.doc
    {
        crate::board::record_board_answer(state, doc, &record.id, read_as, "dashboard");
    }
    let stop = format!("{} {kind}", record.id);
    let said = if words.is_empty() {
        String::new()
    } else {
        format!("\"{words}\"")
    };
    let which = if named.is_empty() {
        String::new()
    } else {
        format!(" ({})", crate::board::named_words(&named, &shown))
    };
    let check_first = if kind == "board" { "" } else { "check, " };
    let text = match decision {
        StopDecision::Approve => format!("{stop} approved by the person in kino. Go on."),
        StopDecision::ApproveWithNotes => format!(
            "{stop} approved by the person in kino, with notes: {said}. Make those changes{which}, then go on."
        ),
        StopDecision::Reject => format!(
            "{stop}: the person asked for a redo in kino: {said}. Fix only what they named{which}, {check_first}then ask again: notes {{action:\"checkpoint\", id:\"{kind}\"}}."
        ),
    };
    let now = Utc::now();
    state.inbox.push(json!({
        "id": format!("inbox-{}", now.timestamp_millis()),
        "kind": "stop",
        "stopId": record.id,
        "text": text,
        "at": now.to_rfc3339(),
    }));
    state.turn_break = Some(true);
    Ok(record)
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
    let approved: Vec<String> = stops
        .iter()
        .filter(|s| s.status.is_passing())
        .map(|s| match s.status {
            StopStatus::NoPerson => format!("{} ({UNSEEN})", s.kind.as_str()),
            _ => s.kind.as_str().to_string(),
        })
        .collect();
    if approved.is_empty() {
        None
    } else {
        Some(format!("stops passed: {}", approved.join(", ")))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_stop_sees_a_new_color_but_not_a_new_name() {
        let doc = |name: &str, red: f64| {
            let mut doc = kino_schema::create_document();
            (doc.id, doc.scenes[0].id) = ("d".into(), "s".into());
            doc.name = name.into();
            doc.scenes[0].background =
                kino_schema::Paint::Solid(if red > 0.0 { "#ff0000" } else { "#000000" }.into());
            doc
        };
        let first = work_print(&doc("a", 0.0));
        assert_eq!(first, work_print(&doc("b", 0.0)));
        assert_ne!(first, work_print(&doc("a", 1.0)));
    }
}
