//! Project creative brief read, write, and checklist helpers matching `backend/agent/brief.mjs`.
//!
//! Empty sections are always omitted from rendered text and JSON summaries so agent replies stay
//! compact and readable.

use std::collections::BTreeMap;

use chrono::Utc;
use kino_store::AgentState;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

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
const MAX_ASKS: usize = 30;
const MAX_LOG: usize = 100;
const MAX_LENGTH_SECONDS: f64 = 4.0 * 3600.0;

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
    /// Effective tolerance: explicit tolerance or max(2% of length, 0.5 s).
    pub fn effective_tolerance(&self) -> f64 {
        self.tolerance
            .unwrap_or_else(|| (self.seconds * 0.02).max(0.5))
    }
}

/// Persisted brief object stored inside `AgentState.brief`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BriefState {
    #[serde(default)]
    pub rev: u64,
    #[serde(default)]
    pub fields: BTreeMap<String, BriefLine>,
    #[serde(default)]
    pub asks: Vec<AskEntry>,
    #[serde(default)]
    pub ask_none: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub about: Option<BriefLine>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length: Option<BriefLength>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub style: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub treatments: Option<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub controls: Option<Value>,
    #[serde(default)]
    pub confirmed: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub confirmed_rev: Option<u64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub no_playback: Option<String>,
    #[serde(default)]
    pub log: Vec<Value>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub updated_at: Option<String>,
}

/// Result returned when applying a brief patch.
#[derive(Debug, Clone)]
pub struct BriefUpdateResult {
    pub brief: BriefState,
    pub changed: Vec<String>,
}

/// Load the typed [`BriefState`] from `AgentState.brief`.
pub fn load_brief(state: &AgentState) -> BriefState {
    state
        .brief
        .as_ref()
        .and_then(|v| serde_json::from_value::<BriefState>(v.clone()).ok())
        .unwrap_or_default()
}

/// Parse a duration value (number or string like `"30s"`, `"120"`, `"15 seconds"`).
fn parse_length_value(raw: &Value) -> Result<Option<BriefLength>, AgentError> {
    if raw.is_null() {
        return Ok(None);
    }
    let parse_num = |v: &Value| -> Option<f64> {
        if let Some(n) = v.as_f64() {
            return Some(n);
        }
        let s = v.as_str()?.trim().to_ascii_lowercase();
        let trimmed = s
            .trim_end_matches("seconds")
            .trim_end_matches("second")
            .trim_end_matches("secs")
            .trim_end_matches("sec")
            .trim_end_matches('s')
            .trim();
        trimmed.parse::<f64>().ok()
    };

    let (seconds, tolerance) = if let Some(obj) = raw.as_object() {
        let s = obj.get("seconds").and_then(parse_num).ok_or_else(|| {
            AgentError::InvalidInput(
                "length must be a positive number of seconds or {seconds, tolerance}.".to_string(),
            )
        })?;
        let tol = match obj.get("tolerance") {
            Some(Value::Null) | None => None,
            Some(v) => Some(parse_num(v).ok_or_else(|| {
                AgentError::InvalidInput(
                    "length.tolerance must be a non-negative number.".to_string(),
                )
            })?),
        };
        (s, tol)
    } else if let Some(s) = parse_num(raw) {
        (s, None)
    } else {
        return Err(AgentError::InvalidInput(
            "length must be a positive number of seconds (e.g. 30) or {seconds:30, tolerance:1}."
                .to_string(),
        ));
    };

    if !seconds.is_finite() || seconds <= 0.0 || seconds > MAX_LENGTH_SECONDS {
        return Err(AgentError::InvalidInput(format!(
            "length.seconds must be > 0 and <= {MAX_LENGTH_SECONDS}."
        )));
    }
    if let Some(t) = tolerance
        && (!t.is_finite() || t < 0.0 || t >= seconds)
    {
        return Err(AgentError::InvalidInput(
            "length.tolerance must be >= 0 and less than length.seconds.".to_string(),
        ));
    }
    let round3 = |v: f64| (v * 1000.0).round() / 1000.0;
    Ok(Some(BriefLength {
        seconds: round3(seconds),
        tolerance: tolerance.map(round3),
    }))
}

fn parse_brief_line(field: &str, value: &Value) -> Result<Option<BriefLine>, AgentError> {
    if value.is_null() {
        return Ok(None);
    }
    if let Some(s) = value.as_str() {
        let trimmed = s.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        return Ok(Some(BriefLine {
            text: trimmed.chars().take(240).collect(),
            by: "guessed".to_string(),
            quote: None,
        }));
    }
    if let Some(obj) = value.as_object() {
        let text = obj
            .get("text")
            .and_then(Value::as_str)
            .map(str::trim)
            .unwrap_or("");
        if text.is_empty() {
            return Err(AgentError::InvalidInput(format!(
                "brief field \"{field}\" requires non-empty text."
            )));
        }
        let by = obj
            .get("by")
            .and_then(Value::as_str)
            .unwrap_or("guessed")
            .trim()
            .to_ascii_lowercase();
        if by != "you" && by != "guessed" {
            return Err(AgentError::InvalidInput(format!(
                "brief field \"{field}.by\" must be \"you\" or \"guessed\"."
            )));
        }
        let quote = obj
            .get("quote")
            .and_then(Value::as_str)
            .map(|q| q.trim().chars().take(240).collect::<String>())
            .filter(|q| !q.is_empty());
        return Ok(Some(BriefLine {
            text: text.chars().take(240).collect(),
            by,
            quote,
        }));
    }
    Err(AgentError::InvalidInput(format!(
        "brief field \"{field}\" must be a string or {{text, by, quote}}."
    )))
}

/// Apply an agent brief patch to `state.brief` and persist it back into `state`.
pub fn apply_brief_patch(
    state: &mut AgentState,
    patch: &Value,
) -> Result<BriefUpdateResult, AgentError> {
    let obj = patch.as_object().ok_or_else(|| {
        AgentError::InvalidInput("brief update must be a JSON object.".to_string())
    })?;

    let mut brief = load_brief(state);
    let mut changed = Vec::new();
    let mut needs_reconfirm = false;

    if let Some(ask_val) = obj.get("ask") {
        if ask_val.is_null() {
            return Err(AgentError::InvalidInput(
                "ask keeps the person's words and cannot be removed.".to_string(),
            ));
        }
        if ask_val
            .as_str()
            .is_some_and(|s| s.trim().eq_ignore_ascii_case("none"))
        {
            if !brief.ask_none {
                brief.ask_none = true;
                changed.push("ask: none".to_string());
            }
        } else {
            let items: Vec<&Value> = match ask_val {
                Value::Array(arr) => arr.iter().collect(),
                other => vec![other],
            };
            for item in items {
                let text = item
                    .as_str()
                    .or_else(|| item.get("text").and_then(Value::as_str))
                    .map(str::trim)
                    .unwrap_or("");
                if text.is_empty() {
                    return Err(AgentError::InvalidInput(
                        "ask must be non-empty text.".to_string(),
                    ));
                }
                if !brief.asks.iter().any(|a| a.text == text) {
                    if brief.asks.len() >= MAX_ASKS {
                        return Err(AgentError::InvalidInput(format!(
                            "ask keeps at most {MAX_ASKS} messages."
                        )));
                    }
                    brief.asks.push(AskEntry {
                        text: text.chars().take(2000).collect(),
                        at: Utc::now().to_rfc3339(),
                    });
                    brief.ask_none = false;
                    changed.push("ask".to_string());
                }
            }
        }
    }

    if let Some(about_val) = obj.get("about") {
        brief.about = parse_brief_line("about", about_val)?;
        changed.push("about".to_string());
    }

    for &field in BRIEF_FIELDS {
        if let Some(val) = obj.get(field) {
            match parse_brief_line(field, val)? {
                Some(line) => {
                    brief.fields.insert(field.to_string(), line);
                }
                None => {
                    brief.fields.remove(field);
                }
            }
            changed.push(field.to_string());
            if field != "idea" {
                needs_reconfirm = true;
            }
        }
    }

    if let Some(len_val) = obj.get("length") {
        brief.length = parse_length_value(len_val)?;
        changed.push("length".to_string());
    }
    if let Some(style_val) = obj.get("style") {
        brief.style = if style_val.is_null() {
            None
        } else {
            Some(style_val.clone())
        };
        changed.push("style".to_string());
    }
    if obj.get("treatments").is_some_and(|t| !t.is_null()) {
        let mut stored = serde_json::to_value(&brief)
            .map_err(|e| AgentError::Internal(format!("Failed to serialize brief: {e}")))?;
        if save_treatments(&mut stored, patch)? {
            // The save raised the revision; the end of this patch raises it once.
            stored["rev"] = json!(brief.rev);
            brief = serde_json::from_value(stored)
                .map_err(|e| AgentError::Internal(format!("Failed to read brief: {e}")))?;
            changed.push("treatments".to_string());
        }
    }
    if let Some(controls_val) = obj.get("controls") {
        brief.controls = if controls_val.is_null() {
            None
        } else {
            Some(controls_val.clone())
        };
        changed.push("controls".to_string());
    }
    if let Some(no_pb) = obj.get("no_playback").or_else(|| obj.get("noPlayback")) {
        if no_pb.is_null() {
            brief.no_playback = None;
        } else if let Some(reason) = no_pb.as_str() {
            brief.no_playback = Some(reason.trim().to_string());
            brief.confirmed = true;
            changed.push("no_playback".to_string());
        }
    }
    if let Some(log_entry) = obj.get("log") {
        let entries: Vec<&Value> = match log_entry {
            Value::Array(arr) => arr.iter().collect(),
            other => vec![other],
        };
        for entry in entries {
            brief.log.push(entry.clone());
            if entry.get("confirmed").and_then(Value::as_bool) == Some(true) {
                brief.confirmed = true;
                brief.confirmed_rev = Some(brief.rev.max(1));
            }
        }
        if brief.log.len() > MAX_LOG {
            let excess = brief.log.len() - MAX_LOG;
            brief.log.drain(0..excess);
        }
        changed.push("log".to_string());
    }
    if obj.get("confirmed").and_then(Value::as_bool) == Some(true) {
        brief.confirmed = true;
        needs_reconfirm = false;
        changed.push("confirmed".to_string());
    }

    if !changed.is_empty() {
        brief.rev += 1;
        if needs_reconfirm && brief.no_playback.is_none() {
            brief.confirmed = false;
        }
        if brief.confirmed {
            brief.confirmed_rev = Some(brief.rev);
        }
        brief.updated_at = Some(Utc::now().to_rfc3339());
        state.brief = Some(
            serde_json::to_value(&brief)
                .map_err(|e| AgentError::Internal(format!("Failed to serialize brief: {e}")))?,
        );
    }

    Ok(BriefUpdateResult { brief, changed })
}

/// Saves `fields.treatments` into a stored brief (JSON) as the original's briefChanges and
/// applyBrief do: 5 treatments become {list, dropped, shown, picked:null}; a pick
/// ({pick, quote?, why?}) is added to the saved ones and, unless the call sends its own, makes the
/// idea line, and the style spec's idea and type (a new list drops the type the old pick saved).
/// A change raises the brief's revision; treatments sent again as saved change nothing. Returns
/// whether it changed. `fields` is the whole call's fields (for the idea and style it sends).
pub fn save_treatments(brief: &mut Value, fields: &Value) -> Result<bool, AgentError> {
    use crate::treatments::{clean_treatments, picked_idea, picked_type, treatments_problem};
    let Some(sent) = fields.get("treatments").filter(|t| !t.is_null()) else {
        return Ok(false);
    };
    let current = brief.get("treatments").filter(|t| !t.is_null()).cloned();
    if let Some(problem) = treatments_problem(sent, current.as_ref()) {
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
