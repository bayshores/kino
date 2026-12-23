//! Project creative brief read, write, and checklist helpers.
//!
//! The brief is stored in the original's shape (brief_save.rs saves it): each line in
//! `fields.<line>`, the person's messages in `fields.ask`, `confirmedRev` and `noPlayback`
//! {reason}. [`load_brief`] reads it, and a brief saved in this crate's older shape (asks, about
//! and a confirmed flag at the top), into one typed view. Empty sections are always omitted from
//! rendered text and JSON summaries so agent replies stay compact and readable.

use std::collections::BTreeMap;

use chrono::Utc;
use kino_store::AgentState;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::brief_save::Changes;
use crate::refusal::Refusal;
use crate::types::AgentError;

/// All brief line names in canonical display order.
pub const BRIEF_FIELDS: &[&str] = &[
    "message",
    "plays_on",
    "made_from",
    "look_sound",
    "never",
    "key_moment",
    "idea",
];

/// Required brief lines (the rest are optional).
pub const REQUIRED_FIELDS: &[&str] = &["message", "plays_on", "made_from", "look_sound", "never"];

/// Maximum person replies allowed before brief confirmation.
pub const REPLY_LIMIT: usize = 10;

/// One brief line attributed to either `"you"` (the person) or `"guessed"` (the agent).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefLine {
    pub text: String,
    pub by: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub quote: Option<String>,
}

/// One recorded person ask message.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AskEntry {
    pub text: String,
    pub at: String,
}

/// Target video duration stored in the brief.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefLength {
    pub seconds: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tolerance: Option<f64>,
}

impl BriefLength {
    /// Effective tolerance: explicit tolerance or max(2% of length, 0.5 s), to the millisecond.
    pub fn effective_tolerance(&self) -> f64 {
        let tolerance = (self.tolerance).unwrap_or_else(|| (self.seconds * 0.02).max(0.5));
        (tolerance * 1000.0).round() / 1000.0
    }
}

/// The typed view of the brief stored in `AgentState.brief`.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefState {
    pub rev: u64,
    pub fields: BTreeMap<String, BriefLine>,
    pub asks: Vec<AskEntry>,
    pub ask_none: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub about: Option<BriefLine>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub length: Option<BriefLength>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub style: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub treatments: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub controls: Option<Value>,
    pub confirmed: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub confirmed_rev: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub no_playback: Option<String>,
    pub log: Vec<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

fn line_of(value: &Value) -> Option<BriefLine> {
    let text = value["text"].as_str()?.trim();
    if text.is_empty() {
        return None;
    }
    Some(BriefLine {
        text: text.to_string(),
        by: value["by"].as_str().unwrap_or("guessed").to_string(),
        quote: value["quote"]
            .as_str()
            .map(str::trim)
            .filter(|q| !q.is_empty())
            .map(String::from),
    })
}

fn object(value: &Value) -> Option<Value> {
    value.is_object().then(|| value.clone())
}

/// Load the typed [`BriefState`] from `AgentState.brief`.
pub fn load_brief(state: &AgentState) -> BriefState {
    if state.brief.is_none() {
        return BriefState::default();
    }
    let brief = crate::brief_save::normalized(state.brief.as_ref());
    let rev = brief["rev"].as_u64().unwrap_or(0);
    let fields = brief["fields"]
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(name, _)| name.as_str() != "ask" && name.as_str() != "about")
        .filter_map(|(name, line)| line_of(line).map(|line| (name.clone(), line)))
        .collect();
    let asks = brief["fields"]["ask"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|entry| {
            let text = entry["text"].as_str().filter(|t| !t.trim().is_empty())?;
            Some(AskEntry {
                text: text.to_string(),
                at: entry["at"].as_str().unwrap_or("").to_string(),
            })
        })
        .collect();
    let length = brief["length"]["seconds"]
        .as_f64()
        .filter(|s| *s > 0.0)
        .map(|seconds| BriefLength {
            seconds,
            tolerance: brief["length"]["tolerance"].as_f64(),
        });
    let confirmed_rev = brief["confirmedRev"].as_u64();
    BriefState {
        rev,
        fields,
        asks,
        ask_none: crate::brief_save::asks_none(Some(&brief)),
        about: line_of(&brief["fields"]["about"]),
        length,
        style: object(&brief["style"]),
        treatments: object(&brief["treatments"]),
        controls: object(&brief["controls"]),
        confirmed: rev > 0 && confirmed_rev == Some(rev),
        confirmed_rev,
        no_playback: brief["noPlayback"]["reason"].as_str().map(String::from),
        log: brief["log"].as_array().cloned().unwrap_or_default(),
        updated_at: brief["savedAt"].as_str().map(String::from),
    }
}

/// Saves a notes brief call's {fields?, log?, no_playback?} into `state.brief` as the original
/// does (brief_save.rs): checked all or nothing against what the person said (their stored
/// messages, stop answers and typed notes), then stored. Returns what changed.
pub fn apply_brief_patch(
    state: &mut AgentState,
    input: &Value,
    client: Option<&str>,
    doc: Option<&kino_schema::Document>,
) -> Result<Changes, Refusal> {
    let current = crate::brief_save::normalized(state.brief.as_ref());
    let said = crate::brief_save::said_elsewhere(state);
    let subject = doc.is_some_and(|doc| crate::order::is_subject_edit(state, doc));
    let mut changes = crate::brief_save::brief_changes(
        &current,
        input,
        &said,
        subject,
        state.extra.get("origin"),
    )?;
    crate::brief_save::apply_changes(state, &mut changes, &input["fields"], client).map_err(
        |error| Refusal {
            code: "bad_input".into(),
            message: error.to_string(),
            details: Map::new(),
        },
    )?;
    Ok(changes)
}

/// Saves `fields.treatments` into a stored brief (JSON): 5 treatments become
/// `{list, dropped, shown, picked: null}`; a pick
/// ({pick, quote?, why?}) is added to the saved ones and, unless the call sends its own, makes the
/// idea line, and the style spec's idea and type (a new list drops the type the old pick saved).
/// A change raises the brief's revision; treatments sent again as saved change nothing. Returns
/// whether it changed. `fields` is the whole call's fields (for the idea and style it sends).
pub fn save_treatments(
    brief: &mut Value,
    fields: &Value,
    origin: Option<&Value>,
) -> Result<bool, AgentError> {
    use crate::treatments::{clean_treatments, picked_idea, picked_type, treatments_problem};
    let Some(sent) = fields.get("treatments").filter(|t| !t.is_null()) else {
        return Ok(false);
    };
    let current = brief.get("treatments").filter(|t| !t.is_null()).cloned();
    let asks = crate::treatments::ask_texts(brief);
    if let Some(problem) = treatments_problem(sent, current.as_ref(), origin, &asks) {
        return Err(AgentError::InvalidInput(problem));
    }
    let picking = sent.get("pick").is_some();
    let treatments = clean_treatments(sent, current.as_ref());
    if current.as_ref() == Some(&treatments) {
        return Ok(false);
    }
    let at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let rev = brief["rev"].as_u64().unwrap_or(0) + 1;
    let sent_style = fields.get("style").is_some();
    let saved_style = brief.get("style").filter(|s| s.is_object()).cloned();
    let mut style: Option<Value> = None;
    if picking && !sent_style {
        let entry = crate::treatments::picked_entry(&treatments)
            .cloned()
            .unwrap_or_default();
        let saved_type = saved_style.as_ref().and_then(|s| s["type"].as_str());
        let type_text = entry["type"].as_str().filter(|t| {
            !t.is_empty()
                && (saved_type.is_none() || saved_type == picked_type(current.as_ref()).as_deref())
        });
        let has_idea = saved_style
            .as_ref()
            .is_some_and(|s| s["idea"].as_str().is_some_and(|i| !i.is_empty()));
        if !has_idea || type_text.is_some_and(|t| Some(t) != saved_type) {
            let mut next = saved_style
                .clone()
                .unwrap_or_else(|| json!({ "by": "guessed" }));
            if !has_idea {
                next["idea"] = entry["idea"].clone();
            }
            if let Some(kind) = type_text {
                next["type"] = json!(kind);
            }
            style = Some(next);
        }
    }
    let old_type = picked_type(current.as_ref());
    if !picking
        && !sent_style
        && old_type.is_some()
        && let Some(saved) = &saved_style
        && saved["type"].as_str() == old_type.as_deref()
    {
        let mut next = saved.clone();
        if let Some(fields) = next.as_object_mut() {
            fields.remove("type");
        }
        style = Some(next);
    }
    if picking
        && fields.get("idea").is_none()
        && let Some(mut idea) = picked_idea(&treatments)
    {
        idea["rev"] = json!(rev);
        idea["at"] = json!(at);
        if !brief["fields"].is_object() {
            brief["fields"] = json!({});
        }
        brief["fields"]["idea"] = idea;
    }
    if let Some(mut style) = style {
        style["rev"] = json!(rev);
        style["at"] = json!(at);
        brief["style"] = style;
    }
    let mut treatments = treatments;
    treatments["rev"] = json!(rev);
    treatments["at"] = json!(at);
    brief["treatments"] = treatments;
    brief["rev"] = json!(rev);
    Ok(true)
}

/// Return a compact JSON representation of the brief, omitting all empty sections.
pub fn read_brief(state: &AgentState) -> Value {
    let brief = load_brief(state);
    let mut out = Map::new();
    if brief.rev > 0 {
        out.insert("rev".to_string(), json!(brief.rev));
    }
    if brief.ask_none {
        out.insert("ask".to_string(), json!("none"));
    } else if !brief.asks.is_empty() {
        out.insert("asks".to_string(), json!(brief.asks));
    }
    if let Some(about) = &brief.about {
        out.insert("about".to_string(), json!(about));
    }
    if !brief.fields.is_empty() {
        out.insert("fields".to_string(), json!(brief.fields));
    }
    if let Some(length) = &brief.length {
        out.insert(
            "length".to_string(),
            json!({
                "seconds": length.seconds,
                "tolerance": length.effective_tolerance(),
            }),
        );
    }
    if let Some(style) = &brief.style {
        out.insert("style".to_string(), style.clone());
    }
    if let Some(treatments) = &brief.treatments {
        out.insert("treatments".to_string(), treatments.clone());
    }
    if let Some(controls) = &brief.controls {
        out.insert("controls".to_string(), controls.clone());
    }
    if brief.confirmed {
        out.insert("confirmed".to_string(), json!(true));
    }
    if let Some(no_pb) = &brief.no_playback {
        out.insert("noPlayback".to_string(), json!(no_pb));
    }
    if !brief.log.is_empty() {
        out.insert("replies".to_string(), json!(brief.log.len()));
    }
    Value::Object(out)
}

/// Compute checklist status for the creative brief (missing required fields, reply budget, ready).
pub fn brief_checklist(state: &AgentState) -> Value {
    let brief = load_brief(state);
    let missing: Vec<&str> = REQUIRED_FIELDS
        .iter()
        .copied()
        .filter(|f| !brief.fields.contains_key(*f))
        .collect();
    let has_brief = brief.rev > 0 || !brief.fields.is_empty() || !brief.asks.is_empty();
    let replies = brief.log.len();
    json!({
        "hasBrief": has_brief,
        "rev": brief.rev,
        "confirmed": brief.confirmed,
        "complete": missing.is_empty(),
        "missing": missing,
        "replies": replies,
        "replyLimit": REPLY_LIMIT,
    })
}

/// Format the brief as compact plain text, omitting empty sections.
pub fn format_brief_text(state: &AgentState) -> String {
    let brief = load_brief(state);
    if brief.rev == 0 && brief.fields.is_empty() && brief.asks.is_empty() && !brief.ask_none {
        return "No brief saved yet.".to_string();
    }
    let mut lines = Vec::new();
    let status = if brief.confirmed {
        "confirmed"
    } else {
        "unconfirmed"
    };
    lines.push(format!("brief rev {} ({status})", brief.rev));

    if brief.ask_none {
        lines.push("  ask: none (no person's words; quotes not checked)".to_string());
    } else if let Some(last) = brief.asks.last() {
        let count_tag = if brief.asks.len() > 1 {
            format!(" ({} messages)", brief.asks.len())
        } else {
            String::new()
        };
        let preview: String = last.text.chars().take(120).collect();
        lines.push(format!("  ask{count_tag}: \"{preview}\""));
    }

    if let Some(about) = &brief.about {
        lines.push(format!("  about ({}): {}", about.by, about.text));
    }

    for &field in BRIEF_FIELDS {
        if let Some(line) = brief.fields.get(field) {
            lines.push(format!("  {field} ({}): {}", line.by, line.text));
        }
    }

    if let Some(length) = &brief.length {
        lines.push(format!(
            "  length: {} s (within {} s)",
            length.seconds,
            length.effective_tolerance()
        ));
    }

    let missing: Vec<&str> = REQUIRED_FIELDS
        .iter()
        .copied()
        .filter(|f| !brief.fields.contains_key(*f))
        .collect();
    if !missing.is_empty() {
        lines.push(format!("  missing: {}", missing.join(", ")));
    }

    lines.join("\n")
}
