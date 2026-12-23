//! Brief save handler for `notes {action:"brief"}`. One call's lines, the person's message
//! (`ask`), length, style, treatments, controls, replies (`log`), and `no_playback` are validated
//! all-or-nothing, then stored: each line in `brief.fields` with its revision, client, and time; their
//! messages in brief.fields.ask as typed ([{text, at}], or [{none:true, at}]); no_playback as
//! {reason, rev, client, at}; the confirmed revision in confirmedRev. A line, style, treatments
//! or length that changes raises the revision once; a line sent again as it is changes nothing.
//! A by:"you" quote must be in what the person said: their stored messages, their stop answers
//! and the notes they typed (a log reply is the agent's note, so it never counts).
//!
//! The style spec is checked, merged and stored by style_spec.rs, the controls by controls.rs.
//! Plain validation and state-update logic (direction-lock lapse and receipt formatting happen in callers).
//! Plain functions over the agent state; no file is read or written here.

use chrono::Utc;
use kino_store::AgentState;
use regex_lite::Regex;
use serde_json::{Map, Value, json};
use std::sync::LazyLock;

use crate::brief::{BRIEF_FIELDS, REPLY_LIMIT, REQUIRED_FIELDS};

/// The keys a notes brief call takes (the original's BRIEF_KEYS plus minimal-intent top-level ask).
pub(crate) const BRIEF_KEYS: [&str; 6] =
    ["action", "project", "fields", "log", "no_playback", "ask"];
/// Keys every tool call may carry besides its own.
const ENVELOPE_KEYS: [&str; 3] = ["why", "next", "projectId"];
const TEXT_LIMIT: usize = 120;
const QUOTE_LIMIT: usize = 120;
const Q_LIMIT: usize = 300;
const A_LIMIT: usize = 2000;
const REASON_LIMIT: usize = 80;
const PER_CALL: usize = 4;
const LOG_KEPT: usize = 100;
const ASK_LIMIT: usize = 2000;
const ASKS_KEPT: usize = 30;
const REJECTED_LIMIT: usize = 120;
const REJECTED_KEPT: usize = 12;
const LENGTH_MAX: f64 = 4.0 * 3600.0;
const LOG_KINDS: [&str; 4] = ["question", "playback", "rejected", "passed_on"];
const LINE_KEYS: [&str; 3] = ["text", "by", "quote"];
const LOG_KEYS: [&str; 5] = ["q", "a", "kind", "rev", "confirmed"];
/// The marker line of ask:"none".
pub(crate) const ASK_NONE_LINE: &str = "ask: none (no person's words; quotes not checked)";
/// The order `step:` asks about missing lines in.
const ASK_ORDER: [&str; 5] = ["message", "look_sound", "never", "plays_on", "made_from"];
const QUESTION_LIMIT: usize = 3;
const SHORT_VIDEO_SECONDS: f64 = 8.0;
const NOT_LINES: [&str; 5] = ["style", "treatments", "length", "controls", "ask"];

/// A refused brief save with its error code, message, and details.
#[derive(Debug, Clone, PartialEq)]
pub struct Refusal {
    pub code: String,
    pub message: String,
    pub details: Map<String, Value>,
}

impl Refusal {
    pub(crate) fn new(code: &str, message: impl Into<String>) -> Self {
        Self {
            code: code.to_string(),
            message: message.into(),
            details: Map::new(),
        }
    }

    pub(crate) fn with(mut self, key: &str, value: Value) -> Self {
        self.details.insert(key.to_string(), value);
        self
    }
}

/// What one save changes (the original's briefChanges result).
#[derive(Debug, Clone, Default)]
pub struct Changes {
    /// Lines that change, in the brief's order; None removes the line.
    pub lines: Vec<(String, Option<Value>)>,
    pub ask: Vec<String>,
    pub ask_none: bool,
    /// Some(None) removes the style; None leaves it.
    pub style: Option<Option<Value>>,
    pub treatments: Option<Value>,
    pub length: Option<Option<Value>>,
    pub controls: Option<Option<Value>>,
    pub log: Vec<Value>,
    pub no_playback: Option<String>,
    pub rejected_dropped: Vec<String>,
    /// True when minimal intent (`ask` only) auto-seeded missing required brief lines.
    pub auto_seeded: bool,
}

impl Changes {
    fn raises_revision(&self) -> bool {
        !self.lines.is_empty()
            || self.style.is_some()
            || self.treatments.is_some()
            || self.length.is_some()
    }
}

fn has_text(value: &Value) -> bool {
    value.as_str().is_some_and(|s| !s.trim().is_empty())
}

/// Characters as the original counts them (UTF-16 units).
fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

fn plural(count: usize, word: &str) -> String {
    if count == 1 {
        format!("{count} {word}")
    } else {
        format!("{count} {word}s")
    }
}

fn closest(word: &str, choices: &[&str]) -> Value {
    let owned: Vec<String> = choices.iter().map(|c| (*c).to_string()).collect();
    json!(crate::refs::closest(word, &owned, 3))
}

/// A string field of 1 to `limit` characters, trimmed; a problem sentence when it is not.
fn text_problem(place: &str, value: &Value, limit: usize) -> Option<String> {
    let Some(text) = value.as_str().map(str::trim).filter(|t| !t.is_empty()) else {
        return Some(format!("{place} is text of 1\u{2013}{limit} characters."));
    };
    let count = length(text);
    (count > limit).then(|| format!("{place} is 1\u{2013}{limit} characters (it has {count})."))
}

/// The person's stored messages, [{text, at}], oldest first.
pub(crate) fn asks_of(brief: Option<&Value>) -> Vec<String> {
    brief
        .and_then(|b| b["fields"]["ask"].as_array())
        .map(|list| {
            list.iter()
                .filter_map(|entry| entry["text"].as_str())
                .filter(|t| !t.trim().is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

/// ask:"none" is stored: no message of a person, on purpose.
pub(crate) fn asks_none(brief: Option<&Value>) -> bool {
    asks_of(brief).is_empty()
        && brief
            .and_then(|b| b["fields"]["ask"].as_array())
            .is_some_and(|list| list.iter().any(|entry| entry["none"] == true))
}

/// Their message is stored, or ask:"none" says there is no person.
pub(crate) fn ask_given(brief: Option<&Value>) -> bool {
    !asks_of(brief).is_empty() || asks_none(brief)
}

/// A brief was saved: a revision, a reply or no_playback (the original's hasBrief).
pub(crate) fn has_brief(brief: Option<&Value>) -> bool {
    brief.is_some_and(|b| {
        b["rev"].as_f64().is_some_and(|r| r != 0.0)
            || b["log"].as_array().is_some_and(|l| !l.is_empty())
            || truthy(&b["noPlayback"])
    })
}

pub(crate) fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

fn rev_of(brief: &Value) -> u64 {
    brief["rev"].as_u64().unwrap_or(0)
}

pub(crate) fn is_confirmed(brief: &Value) -> bool {
    let rev = rev_of(brief);
    rev > 0 && brief["confirmedRev"].as_u64() == Some(rev)
}

/// Confirmed, or settled without a playback.
pub(crate) fn is_settled(brief: &Value) -> bool {
    is_confirmed(brief) || truthy(&brief["noPlayback"])
}

/// A brief saved before the original's storage was ported (asks, about, askNone, a plain
/// noPlayback and a confirmed flag at the top) in the original's shape; other briefs unchanged.
pub(crate) fn normalized(brief: Option<&Value>) -> Value {
    let mut out = json!({ "rev": 0, "savedAt": null, "confirmedRev": null, "noPlayback": null, "fields": {}, "log": [] });
    let Some(saved) = brief.and_then(Value::as_object) else {
        return out;
    };
    for (key, value) in saved {
        out[key] = value.clone();
    }
    if !out["fields"].is_object() {
        out["fields"] = json!({});
    }
    if !out["log"].is_array() {
        out["log"] = json!([]);
    }
    let Some(map) = out.as_object_mut() else {
        return out;
    };
    let asks = map.remove("asks");
    let none = map.remove("askNone");
    let about = map.remove("about");
    let confirmed = map.remove("confirmed");
    map.remove("updatedAt");
    if let Some(reason) = map
        .get("noPlayback")
        .and_then(Value::as_str)
        .map(String::from)
    {
        map.insert("noPlayback".into(), json!({ "reason": reason }));
    }
    let rev = map.get("rev").and_then(Value::as_u64).unwrap_or(0);
    if confirmed == Some(json!(true)) && map.get("confirmedRev").is_none_or(Value::is_null) {
        map.insert("confirmedRev".into(), json!(rev));
    }
    let fields = map
        .get_mut("fields")
        .and_then(Value::as_object_mut)
        .expect("fields is an object");
    if let Some(Value::Array(list)) = asks
        && !fields.contains_key("ask")
        && !list.is_empty()
    {
        fields.insert("ask".into(), Value::Array(list));
    } else if none == Some(json!(true)) && !fields.contains_key("ask") {
        fields.insert("ask".into(), json!([{ "none": true }]));
    }
    if let Some(about) = about.filter(Value::is_object)
        && !fields.contains_key("about")
    {
        fields.insert("about".into(), about);
    }
    out
}

// ---- the person's words ------------------------------------------------------------------------

/// The words of a text, lowercase, apostrophes kept inside a word ("don't").
fn words_of(text: &str) -> Vec<String> {
    let text = text.to_lowercase().replace(['\u{2018}', '\u{2019}'], "'");
    let chars: Vec<char> = text.chars().collect();
    let mut words = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        if !chars[i].is_alphanumeric() {
            i += 1;
            continue;
        }
        let start = i;
        loop {
            while i < chars.len() && chars[i].is_alphanumeric() {
                i += 1;
            }
            if i + 1 < chars.len() && chars[i] == '\'' && chars[i + 1].is_alphanumeric() {
                i += 1;
                continue;
            }
            break;
        }
        words.push(chars[start..i].iter().collect());
    }
    words
}

/// Scripts written without spaces between words.
fn unspaced(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(c as u32,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3040..=0x309F | 0x30A0..=0x30FF
            | 0x0E00..=0x0E7F | 0x0E80..=0x0EFF | 0x1780..=0x17FF | 0x1000..=0x109F)
    })
}

fn squash(text: &str) -> String {
    text.to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// True when the quote is in one of the texts: whole words, any case (the original's isSaid).
pub(crate) fn is_said(quote: &str, texts: &[String]) -> bool {
    let need = words_of(quote).join(" ");
    if !need.is_empty() && !unspaced(quote) {
        return texts
            .iter()
            .any(|text| format!(" {} ", words_of(text).join(" ")).contains(&format!(" {need} ")));
    }
    let plain = squash(quote);
    !plain.is_empty() && texts.iter().any(|text| squash(text).contains(&plain))
}

fn sentences(text: &str) -> Vec<String> {
    static SPLIT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[.!?]\s+|\n+").unwrap());
    let mut out = Vec::new();
    let mut last = 0;
    for found in SPLIT.find_iter(text) {
        // Keep each sentence's own terminal punctuation mark.
        let end = if found.as_str().starts_with('\n') {
            found.start()
        } else {
            found.start() + 1
        };
        out.push(text[last..end].trim().to_string());
        last = found.end();
    }
    out.push(text[last..].trim().to_string());
    out.into_iter().filter(|s| !s.is_empty()).collect()
}

/// The sentence of the texts that shares the most words with the quote, cut to 160 characters.
fn closest_sentence(quote: &str, texts: &[String]) -> String {
    let want: std::collections::HashSet<String> = words_of(quote).into_iter().collect();
    let mut best: (i64, String) = (-1, String::new());
    for text in texts {
        for sentence in sentences(text) {
            let shared: std::collections::HashSet<String> = words_of(&sentence)
                .into_iter()
                .filter(|w| want.contains(w))
                .collect();
            if shared.len() as i64 > best.0 {
                best = (shared.len() as i64, sentence);
            }
        }
    }
    best.1.chars().take(160).collect()
}

/// What the person said outside the brief's messages: their stop answers and the notes they typed.
pub(crate) fn said_elsewhere(state: &AgentState) -> Vec<String> {
    // A stop no person saw holds the task's words, not a person's answer.
    let answered = state.stops.iter().filter(|round| !unseen(round));
    let stops = answered.filter_map(|round| {
        let answer = &round["answer"];
        answer
            .as_str()
            .or_else(|| answer["words"].as_str())
            .map(String::from)
    });
    let notes = state
        .notes
        .iter()
        .filter(|note| note["typed"] == true || note["from"] == "you")
        .filter_map(|note| note["text"].as_str().map(String::from));
    stops
        .chain(notes)
        .filter(|w| !w.trim().is_empty())
        .collect()
}

/// A stop that went on without a person.
fn unseen(round: &Value) -> bool {
    round["status"] == crate::stops::NO_PERSON_STATUS
}

/// What the person is known to have said, for the quote check.
struct Said {
    texts: Vec<String>,
    logged: Vec<String>,
    missing: bool,
    none: bool,
}

fn said_by(
    current: &Value,
    sent_asks: &[String],
    sent_none: bool,
    entries: &[Value],
    extra: &[String],
) -> Said {
    let mut asks = asks_of(Some(current));
    asks.extend(sent_asks.iter().cloned());
    let answers = |list: &[Value]| -> Vec<String> {
        list.iter()
            .filter(|e| e.is_object() && e["kind"] != "rejected")
            .filter_map(|e| e["a"].as_str())
            .filter(|a| !a.trim().is_empty())
            .map(String::from)
            .collect()
    };
    let mut texts = asks.clone();
    texts.extend(extra.iter().filter(|t| !t.trim().is_empty()).cloned());
    let mut logged = answers(
        current["log"]
            .as_array()
            .map(Vec::as_slice)
            .unwrap_or_default(),
    );
    logged.extend(answers(entries));
    let none = asks.is_empty() && (sent_none || asks_none(Some(current)));
    Said {
        texts,
        logged,
        missing: asks.is_empty() && !none,
        none,
    }
}

fn not_said(place: &str, quote: &str, said: &Said) -> Refusal {
    let mut refused = not_said_about(place, quote, said);
    if place == "treatments.quote" {
        refused.message.push_str(" For a pick, by:\"guessed\" is not a field (a pick takes pick, quote and why): send your own pick {pick:\"A\", why:\"<why a viewer would retell it, 1 to 80 characters>\"}. If they said \"your call\", record it first: notes {action:\"answer\", id:\"treatments\", words:\"<their words>\", read_as:\"your call\"}.");
    }
    refused
}

fn not_said_about(place: &str, quote: &str, said: &Said) -> Refusal {
    if !said.logged.is_empty() && is_said(quote, &said.logged) {
        let line = place.strip_suffix(".quote").unwrap_or(place);
        return Refusal::new("quote_not_said", format!("Send fields.ask:\"<their message, pasted whole>\" with this line if they typed these words, or {line} by:\"guessed\" (no quote) if not: {place} is only in a log reply, and a log reply is your note of what they said, not their words (a stored ask, a stop answer or a note they typed is)."))
            .with("closest", Value::Null)
            .with("logged", json!(true));
    }
    if said.missing {
        return Refusal::new("quote_not_said", format!("{place} is their words, but no message of theirs is stored to check it against: store it first (ask:\"<their message, pasted whole>\"; ask:\"none\" when no person is giving one), then send this again. If they did not say it, send by:\"guessed\"."))
            .with("closest", Value::Null);
    }
    let near = closest_sentence(quote, &said.texts);
    let near_value = if near.is_empty() {
        Value::Null
    } else {
        json!(near)
    };
    if said.none {
        return Refusal::new("quote_not_said", format!("{place} is not in a stop answer or a note they typed. ask is \"none\", so nothing else can check it: send by:\"guessed\"."))
            .with("closest", near_value);
    }
    let shown = if near.is_empty() {
        String::new()
    } else {
        format!(" (closest: \"{near}\")")
    };
    Refusal::new("quote_not_said", format!("{place} is not in anything they said{shown}. Copy their exact words from their message; if they did not say it, send by:\"guessed\"."))
        .with("closest", near_value)
}

fn quote_problem(place: &str, quote: &str, said: &Said) -> Option<Refusal> {
    (said.missing || !is_said(quote, &said.texts)).then(|| not_said(place, quote, said))
}

// ---- one line ----------------------------------------------------------------------------------

fn yours_problem(name: &str, current: &Value) -> Refusal {
    let quote = current["quote"].as_str().unwrap_or("");
    Refusal::new(
        "yours",
        format!(
            "{name} is the person's (\"{quote}\"). Ask them in the chat, then save their new words with by:\"you\"."
        ),
    )
}

/// Every problem with one line: each limit it breaks, so one resend fixes them all.
fn line_problems(name: &str, line: &Value, current: &Value, said: &Said) -> Vec<Refusal> {
    if name == "pick" {
        return vec![Refusal::new("bad_input", "pick goes inside treatments: fields:{treatments:{pick:\"A\", why:\"<why a viewer would retell it, 1 to 80 characters>\"}} for your own pick, or {pick:\"A\", quote:\"<their words>\"} for theirs.").with("didYouMean", json!(["treatments"]))];
    }
    if ["spine", "signature", "signatures", "fonts", "moments"].contains(&name) {
        return vec![Refusal::new(
            "bad_input",
            format!(
                "{name} goes inside fields.style, for example: {}",
                crate::style_spec::STYLE_EXAMPLE
            ),
        )];
    }
    if !BRIEF_FIELDS.contains(&name) && name != "about" {
        let mut all: Vec<&str> = BRIEF_FIELDS.to_vec();
        all.extend(["about", "ask", "style", "treatments", "length", "controls"]);
        return vec![Refusal::new("bad_input", format!("{name} is not a brief line; the lines are {}, about, ask (their message), style (the style spec), treatments, length (seconds) and controls.", BRIEF_FIELDS.join(", "))).with("didYouMean", closest(name, &all))];
    }
    if line.is_null() {
        let yours = (current["by"] == "you").then(|| yours_problem(name, current));
        return yours.into_iter().collect();
    }
    let Some(obj) = line.as_object() else {
        return vec![Refusal::new(
            "bad_input",
            format!(
                "{name} is text (your guess), {{text, by:\"you\"|\"guessed\", quote?}}, or null to remove it."
            ),
        )];
    };
    let mut found = Vec::new();
    let extra: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !LINE_KEYS.contains(k))
        .collect();
    if let Some(first) = extra.first() {
        found.push(
            Refusal::new(
                "bad_input",
                format!("{name} takes text, by and quote, not {}.", extra.join(", ")),
            )
            .with("didYouMean", closest(first, &LINE_KEYS)),
        );
    }
    let by = obj.get("by").and_then(Value::as_str).unwrap_or("");
    if by != "you" && by != "guessed" {
        found.push(Refusal::new(
            "bad_input",
            format!(
                "{name}.by is \"you\" (the person said it; send quote) or \"guessed\" (your call)."
            ),
        ));
    } else if name == "about" && by != "you" && !said.none {
        found.push(Refusal::new(
            "bad_input",
            "about is who or what the video is about, in their words: by:\"you\" with quote (by:\"guessed\" only when ask is \"none\"). Quote the part of their message that says what it is for.",
        ));
    }
    let text = &line["text"];
    if let Some(problem) = text_problem(&format!("{name}.text"), text, TEXT_LIMIT) {
        let over = text
            .as_str()
            .map_or(0, |t| length(t.trim()) as i64 - TEXT_LIMIT as i64);
        let keep = if over > 0 {
            format!(
                "Cut {over} character{}: keep",
                if over == 1 { "" } else { "s" }
            )
        } else {
            "Keep".to_string()
        };
        found.push(Refusal::new(
            "bad_input",
            format!("{problem} {keep} the line short; the quote holds their words."),
        ));
    }
    let text = text.as_str().unwrap_or("").trim();
    if by == "you" {
        let quote = &line["quote"];
        if !has_text(quote) {
            found.push(Refusal::new("quote_needed", format!("{name} is by:\"you\", so it needs quote: the person's exact words from the chat, copied, not retold. If they did not say it, send by:\"guessed\".")).with("example", json!({ name: { "text": text, "by": "you", "quote": "<their exact words>" } })));
            return found;
        }
        if let Some(problem) = text_problem(&format!("{name}.quote"), quote, QUOTE_LIMIT) {
            found.push(Refusal::new(
                "bad_input",
                format!("{problem} Copy the part of their message that says it."),
            ));
        }
        let quote = quote.as_str().unwrap_or("").trim();
        let same = current["by"] == "you" && current["text"] == text && current["quote"] == quote;
        if !same {
            found.extend(quote_problem(&format!("{name}.quote"), quote, said));
        }
    } else if by == "guessed" && has_text(&line["quote"]) {
        found.push(Refusal::new(
            "bad_input",
            format!(
                "{name} is by:\"guessed\", so it has no quote. If the person said it, send by:\"you\" with the quote."
            ),
        ));
    }
    if current["by"] == "you" && by == "guessed" {
        found.push(yours_problem(name, current));
    }
    found
}

// ---- length and ask ----------------------------------------------------------------------------

fn seconds_of(value: &Value) -> Value {
    static NUMBER: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^\s*(\d+(?:\.\d+)?)\s*(?:s|sec|secs|second|seconds)?\s*$").unwrap()
    });
    match value.as_str() {
        Some(text) => NUMBER
            .captures(text)
            .and_then(|c| c[1].parse::<f64>().ok())
            .map_or_else(|| value.clone(), |n| json!(n)),
        None => value.clone(),
    }
}

/// The first length `text` states, as (seconds, tolerance, its bytes). A range stays a range:
/// "30 to 40 s" is 35 within 5, "under a minute" 30 within 30, "about 35 s" 35 within 3.5.
fn stated_length(text: &str) -> Option<(f64, Option<f64>, std::ops::Range<usize>)> {
    static SAID: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"(?i)(?:(?:\b(?P<q>under|less than|at most|no (?:more|longer) than|up to",
            r"|max(?:imum)?(?: of)?|about|around|roughly|approximately)\s+|(?P<near>~)\s*))?",
            r"(?:\b(?P<between>between)\s+)?",
            r"\b(?P<a>\d{1,3}(?:\.\d+)?|a|one)",
            r"(?:\s*(?:s|sec|secs|seconds?)?\s*(?P<joint>-|\x{2013}|\bto\b|\band\b)\s*",
            r"(?P<b>\d{1,3}(?:\.\d+)?))?",
            r"\s*(?P<unit>s|sec|secs|seconds?|min|mins|minutes?)\b",
        ))
        .unwrap()
    });
    SAID.captures_iter(text).find_map(|said| {
        let unit = if said["unit"].to_ascii_lowercase().starts_with('m') {
            60.0
        } else {
            1.0
        };
        let q = said.name("q").map(|q| q.as_str().to_ascii_lowercase());
        let near = said.name("near").is_some()
            || matches!(
                q.as_deref(),
                Some("about" | "around" | "roughly" | "approximately")
            );
        let most = q.is_some() && !near;
        let a = match said["a"].parse::<f64>() {
            Ok(a) => a * unit,
            // "a minute" is a length only where a word says how to read it.
            Err(_) if unit == 60.0 && (near || most) => unit,
            Err(_) => return None,
        };
        let b = said
            .name("b")
            .and_then(|b| b.as_str().parse::<f64>().ok())
            .map(|b| b * unit);
        let joined_by_and = said
            .name("joint")
            .is_some_and(|j| j.as_str().eq_ignore_ascii_case("and"));
        let (seconds, tolerance) = match b {
            Some(b) if b > a && (!joined_by_and || said.name("between").is_some()) => {
                ((a + b) / 2.0, Some((b - a) / 2.0))
            }
            // "6 and 30 s" are two lengths: the second one.
            Some(b) => (b, None),
            None if most => (a / 2.0, Some(a / 2.0)),
            None if near => (a, Some((a * 0.1).max(2.0).min(a))),
            None => (a, None),
        };
        let whole = said.get(0)?.range();
        (seconds > 0.0 && seconds <= LENGTH_MAX).then_some((seconds, tolerance, whole))
    })
}

/// A length as people read it: a wide tolerance is said as its two ends.
fn length_words(seconds: f64, tolerance: f64) -> String {
    let round = |n: f64| crate_number((n * 1000.0).round() / 1000.0);
    if tolerance > seconds * 0.101 {
        format!(
            "{} to {} s",
            round(seconds - tolerance),
            round(seconds + tolerance)
        )
    } else {
        format!("{} s (within {} s)", round(seconds), round(tolerance))
    }
}

fn clean_length(value: &Value) -> Result<Value, String> {
    let how = "length is the video's length in seconds (30), a range (\"30-40 s\", {from:30, to:40}) or {seconds:30, tolerance:1}; null removes it.";
    let worded = value.as_str().and_then(|text| {
        let text = text.trim();
        let (seconds, tolerance, at) = stated_length(text)?;
        (at == (0..text.len())).then(|| json!({ "seconds": seconds, "tolerance": tolerance }))
    });
    let sent = if let Some(worded) = worded {
        worded
    } else if value.is_number() || value.is_string() {
        json!({ "seconds": seconds_of(value) })
    } else if let (Some(from), Some(to)) = (
        value["from"].as_f64(),
        value["to"]
            .as_f64()
            .filter(|_| value.as_object().is_some_and(|o| o.len() == 2)),
    ) && to >= from
    {
        json!({ "seconds": (from + to) / 2.0, "tolerance": (to - from) / 2.0 })
    } else {
        value.clone()
    };
    let Some(obj) = sent.as_object() else {
        return Err(how.to_string());
    };
    if obj.keys().any(|k| k != "seconds" && k != "tolerance") {
        return Err(how.to_string());
    }
    let seconds = obj.get("seconds").map(seconds_of).and_then(|v| v.as_f64());
    let Some(seconds) = seconds.filter(|s| s.is_finite() && *s > 0.0 && *s <= LENGTH_MAX) else {
        return Err(format!("{how} seconds is over 0 and at most {LENGTH_MAX}."));
    };
    let tolerance = match obj.get("tolerance").map(seconds_of) {
        None | Some(Value::Null) => None,
        Some(t) => match t.as_f64() {
            Some(t) if t.is_finite() && t >= 0.0 && t <= seconds => Some(t),
            _ => {
                return Err(format!(
                    "{how} tolerance is 0 or more seconds, at most the length."
                ));
            }
        },
    };
    let round = |n: f64| crate_number((n * 1000.0).round() / 1000.0);
    Ok(json!({ "seconds": round(seconds), "tolerance": tolerance.map(round) }))
}

/// A number as the original stores it: whole numbers without ".0".
fn crate_number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

fn new_asks(value: &Value, current: &Value) -> Result<Vec<String>, Refusal> {
    let how = "ask is their message, pasted whole: ask:\"<what they typed>\" (a list of up to 4 for several messages).";
    if value.is_null() {
        return Err(Refusal::new(
            "yours",
            "ask is the person's own words; kino keeps them as typed and nothing removes them.",
        ));
    }
    let list: Vec<&Value> = match value {
        Value::Array(items) => items.iter().collect(),
        other => vec![other],
    };
    if list.is_empty() || list.len() > PER_CALL {
        return Err(Refusal::new(
            "bad_input",
            format!("{how} At most {PER_CALL} per call."),
        ));
    }
    let stored = asks_of(Some(current));
    let mut fresh: Vec<String> = Vec::new();
    for item in list {
        let text = if item.is_string() {
            item.clone()
        } else if item
            .as_object()
            .is_some_and(|o| o.keys().all(|k| k == "text"))
        {
            item["text"].clone()
        } else {
            Value::Null
        };
        if let Some(problem) = text_problem("ask", &text, ASK_LIMIT) {
            return Err(Refusal::new("bad_input", format!("{problem} {how}")));
        }
        let typed = text.as_str().unwrap_or("").trim().to_string();
        if typed.starts_with('<')
            && typed.ends_with('>')
            && !typed[1..typed.len() - 1].contains(['<', '>'])
        {
            return Err(Refusal::new(
                "bad_input",
                format!("{how} It still holds the placeholder {typed}."),
            ));
        }
        if !stored.contains(&typed) && !fresh.contains(&typed) {
            fresh.push(typed);
        }
    }
    if stored.len() + fresh.len() > ASKS_KEPT {
        return Err(Refusal::new(
            "bad_input",
            format!("ask keeps at most {ASKS_KEPT} messages."),
        ));
    }
    Ok(fresh)
}

// ---- the save ----------------------------------------------------------------------------------

const RECOVERY_CALL: &str = r#"notes {"action":"brief","ask":"<paste their message>"}"#;

/// The unknown keys of a notes brief call, as the original refuses them, or None.
pub(crate) fn unknown_keys(input: &Value) -> Option<Refusal> {
    let unknown: Vec<&str> = input
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(k, v)| {
            !v.is_null()
                && !BRIEF_KEYS.contains(&k.as_str())
                && !ENVELOPE_KEYS.contains(&k.as_str())
        })
        .map(|(k, _)| k.as_str())
        .collect();
    let first = unknown.first()?;
    Some(
        Refusal::new(
            "bad_input",
            format!(
                "brief takes fields, log and no_playback, not {}; nothing was saved.",
                unknown.join(", ")
            ),
        )
        .with("didYouMean", closest(first, &BRIEF_KEYS[2..]))
        .with("next", json!(RECOVERY_CALL)),
    )
}

fn trim_to_limit(text: &str, max_chars: usize) -> String {
    let collapsed = text.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut out = String::new();
    let mut units = 0usize;
    for ch in collapsed.chars() {
        let len = ch.len_utf16();
        if units + len > max_chars {
            break;
        }
        out.push(ch);
        units += len;
    }
    out.trim().to_string()
}

/// Auto-seed sensible guessed brief lines (and optional duration) from a minimal user prompt.
/// Zero quote checks are required because every seeded field is marked `by: "guessed"`.
pub(crate) fn seed_from_ask(
    ask: &str,
    media_hint: Option<&str>,
    doc_duration: Option<f64>,
) -> (Vec<(String, Value)>, Option<Value>) {
    static NEVER_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)^\s*(?:no|don't|do not|avoid|without)\s+([a-z0-9 '-]{2,48})$").unwrap()
    });
    // After "no" or "don't": the form of the film ("no cut anywhere") or how to work ("no person
    // is available", "don't ask"), neither of them a thing in the picture or the sound.
    static NOT_SEEN_RE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(concat!(
            r"^(?:(?:a|an|any|single|visible|hard|jump|more|other|the)\s+)*(?:cuts?|cutting|edits?|splices?)",
            r"(?:\s+(?:anywhere|at all|between|in|inside|during|until|away|to)\b.*)?$",
            r"|^(?:any\s+|more\s+|follow-up\s+)?(?:questions?|approvals?|confirmations?|permission|need|hurry|deadline|budget|time limit)\b",
            r"|^(?:ask|wait|install|download|hurry|bother|forget|spend|guess|assume)\b",
            r"|^stop\s+(?:until|to|and ask|for)\b",
            r"|\b(?:is|are|will be)\s+(?:available|here|around|online|reachable|there to|needed|required)\b",
            r"|\b(?:can|will|to)\s+(?:answer|reply|approve|ask|help)\b",
        ))
        .unwrap()
    });
    // "no footage", "without photos or video clips": what the film is not made from.
    static LEFT_OUT_RE: LazyLock<Regex> = LazyLock::new(|| {
        let kinds = "(?:footage|photos?|images?|clips?|videos?|music|songs?|voiceover|voice|screenshots?|recordings?)";
        Regex::new(&format!(
            r"\b(?:no|without|avoid|don't use|do not use|never use)\s+(?:any\s+)?(?:\w+\s+)?{kinds}(?:\s+{kinds})?(?:\s+(?:or|and|nor)\s+(?:\w+\s+)?{kinds})*"
        ))
        .unwrap()
    });

    // "our launch video" is a file; "make a video" is the job.
    static THEIR_VIDEO_RE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"\b(?:my|our|these|those)\s+(?:\w+\s+)?videos?\b").unwrap());

    let cleaned = ask.split_whitespace().collect::<Vec<_>>().join(" ");
    let first_sentence = cleaned
        .split(['.', '!', '?', '\n'])
        .map(str::trim)
        .find(|s| !s.is_empty())
        .unwrap_or(cleaned.as_str());
    let message = trim_to_limit(first_sentence, TEXT_LIMIT);
    let about = trim_to_limit(first_sentence, TEXT_LIMIT);
    let lower = cleaned.to_ascii_lowercase();

    let (plays_text, named) = if [
        "phone", "tiktok", "reel", "reels", "shorts", "vertical", "9:16", "portrait", "stories",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        ("portrait (9:16 vertical)", Some("portrait"))
    } else if ["square", "1:1"].iter().any(|kw| lower.contains(kw)) {
        ("square (1:1)", Some("square"))
    } else if [
        "youtube",
        "16:9",
        "landscape",
        "desktop",
        "widescreen",
        "wide",
        "trailer",
    ]
    .iter()
    .any(|kw| lower.contains(kw))
    {
        ("landscape (16:9)", Some("landscape"))
    } else {
        ("landscape (default 16:9)", Some("landscape"))
    };

    let made_from = if let Some(hint) = media_hint.map(str::trim).filter(|s| !s.is_empty()) {
        trim_to_limit(hint, TEXT_LIMIT)
    } else {
        let mut parts: Vec<&str> = Vec::new();
        let used = LEFT_OUT_RE.replace_all(&lower, " ");
        if THEIR_VIDEO_RE.is_match(&used) {
            parts.push("video footage");
        }
        for (kw, label) in [
            ("clip", "video clips"),
            ("footage", "video footage"),
            ("photo", "photos"),
            ("image", "images"),
            ("screenshot", "screenshots"),
            ("screen rec", "screen recordings"),
            ("screencast", "screen recordings"),
            ("song", "music track"),
            ("music", "music track"),
            ("beat", "music track"),
            ("voice", "voiceover"),
        ] {
            if used.contains(kw) && !parts.contains(&label) {
                parts.push(label);
            }
        }
        let left_out: Vec<&str> = (LEFT_OUT_RE.find_iter(&lower))
            .map(|found| found.as_str())
            .filter(|found| {
                (["footage", "photo", "image", "clip", "video", "recording"].iter())
                    .any(|kind| found.contains(kind))
            })
            .collect();
        if parts.is_empty() && !left_out.is_empty() {
            trim_to_limit(
                &format!("made in kino: {}", left_out.join(", ")),
                TEXT_LIMIT,
            )
        } else if parts.is_empty() {
            "project media (clips, stills, or audio)".to_string()
        } else {
            trim_to_limit(&parts.join(", "), TEXT_LIMIT)
        }
    };

    let mut tones: Vec<&str> = Vec::new();
    for kw in [
        "raw",
        "clean",
        "minimal",
        "bold",
        "fast",
        "punchy",
        "cinematic",
        "calm",
        "warm",
        "retro",
        "editorial",
        "hype",
        "moody",
        "bright",
        "daylight",
        "sunlit",
        "paper",
        "light",
        "airy",
        "chromatic",
        "cobalt",
        "terracotta",
        "forest",
        "sage",
        "vibrant",
        "dark",
        "crisp",
        "smooth",
        "snappy",
        "tactile",
        "kinetic",
        "documentary",
        "technical",
        "playful",
    ] {
        if lower.contains(kw) && !tones.contains(&kw) {
            tones.push(kw);
        }
    }
    let look_sound = if tones.is_empty() {
        "clean, readable motion with beat-paced cuts".to_string()
    } else {
        trim_to_limit(
            &format!("{} pacing with clear, readable type", tones.join(", ")),
            TEXT_LIMIT,
        )
    };

    let never: Vec<String> = cleaned
        .split(['.', '!', '?', ',', ';', ':'])
        .filter_map(|clause| NEVER_RE.captures(clause))
        .filter_map(|c| c.get(1).map(|m| m.as_str().trim().to_string()))
        .filter(|phrase| {
            let low = phrase.to_ascii_lowercase();
            !phrase.is_empty()
                && ![
                    "idea",
                    "clue",
                    "worries",
                    "worry",
                    "problem",
                    "doubt",
                    "matter",
                    "preference",
                    "rush",
                ]
                .iter()
                .any(|filler| low == *filler || low.starts_with(&format!("{filler} ")))
                && !NOT_SEEN_RE.is_match(&low)
        })
        .collect();
    let never = if never.is_empty() {
        "none said (no clashing overlays or clutter)".to_string()
    } else {
        trim_to_limit(&format!("avoid {}", never.join(", ")), TEXT_LIMIT)
    };

    let mut plays_line = json!({ "text": plays_text, "by": "guessed" });
    if let Some(shape) = named {
        plays_line["named"] = json!(shape);
    }

    let lines = vec![
        (
            "about".to_string(),
            json!({ "text": about, "by": "guessed" }),
        ),
        (
            "message".to_string(),
            json!({ "text": message, "by": "guessed" }),
        ),
        ("plays_on".to_string(), plays_line),
        (
            "made_from".to_string(),
            json!({ "text": made_from, "by": "guessed" }),
        ),
        (
            "look_sound".to_string(),
            json!({ "text": look_sound, "by": "guessed" }),
        ),
        (
            "never".to_string(),
            json!({ "text": never, "by": "guessed" }),
        ),
    ];

    let length = stated_length(&cleaned)
        .map(|(seconds, tolerance, _)| (seconds, tolerance))
        .or_else(|| {
            doc_duration
                .filter(|s| *s > 0.0 && *s <= LENGTH_MAX)
                .map(|s| (s, None))
        })
        .map(|(seconds, tolerance)| {
            json!({ "seconds": crate_number(seconds), "tolerance": tolerance.map(crate_number) })
        });

    (lines, length)
}

/// ask:"none": no message of a person, on purpose.
fn says_none(ask: &Value) -> bool {
    ask.as_str()
        .is_some_and(|text| text.trim().eq_ignore_ascii_case("none"))
}

/// The person's messages in a save, whether the call put them in `ask`, in `fields.ask` or in both.
/// The rest of a save reads only this, so a message is never lost for where it stands. An empty
/// one or "none" beside a message is left out.
fn sent_asks(input: &Value) -> Vec<&Value> {
    let empty = |ask: &Value| ask.is_null() || ask.as_str().is_some_and(|t| t.trim().is_empty());
    let (top, field) = (input.get("ask"), input["fields"].get("ask"));
    let mut said: Vec<&Value> = [top, field]
        .into_iter()
        .flatten()
        .filter(|ask| !empty(ask) && !says_none(ask))
        .collect();
    said.dedup();
    if said.is_empty() {
        said.extend(top.filter(|ask| says_none(ask)).or(field));
    }
    said
}

/// Checks a save ({fields?, log?, no_playback?, ask?}) against the brief as it is now (the original's
/// briefChanges): every problem of the call is collected, so one resend fixes them all.
/// `subject`: an edit of a subject in footage, so the style's idea and signature help name it.
/// `origin` (state.origin) lets a treatment pick take D, the dropped one that names its word.
pub fn brief_changes(
    current: &Value,
    input: &Value,
    recorded: &[String],
    subject: bool,
    origin: Option<&Value>,
) -> Result<Changes, Refusal> {
    let fields = &input["fields"];
    let log = &input["log"];
    let no_playback = &input["no_playback"];
    if !fields.is_null() && !fields.is_object() {
        return Err(Refusal::new(
            "bad_input",
            "fields is an object of lines: {never:{text, by:\"you\", quote}}; null removes a line.",
        ));
    }
    if !log.is_null() && !log.is_array() {
        return Err(Refusal::new(
            "bad_input",
            "log is a list of the person's replies: [{q, a, kind?}].",
        ));
    }
    let empty = Map::new();
    let sent_fields = fields.as_object().unwrap_or(&empty);
    let sent = |key: &str| sent_fields.contains_key(key);
    let asks = sent_asks(input);
    let ask_none = asks.iter().any(|ask| says_none(ask));
    // One plain message, or two: the short form.
    let plain_ask = asks
        .iter()
        .map(|ask| ask.as_str().map(str::trim).filter(|t| !t.is_empty()))
        .collect::<Option<Vec<&str>>>()
        .filter(|texts| !texts.is_empty() && !ask_none);
    let all_shorthand_fields = sent_fields.iter().all(|(k, v)| {
        k == "ask"
            || (k == "length" && (v.is_null() || clean_length(v).is_ok()))
            || ((BRIEF_FIELDS.contains(&k.as_str()) || k == "about")
                && v.as_str().is_some_and(|s| !s.trim().is_empty()))
    });
    let no_strict_extras = no_playback.is_null()
        && log.as_array().is_none_or(|l| l.is_empty())
        && !sent("style")
        && !sent("treatments")
        && !sent("controls");
    let minimal_ask =
        plain_ask.filter(|_| no_strict_extras && (sent_fields.is_empty() || all_shorthand_fields));
    let picking = sent("treatments") && fields["treatments"].get("pick").is_some();
    let mut lines: Vec<(String, Value)> = sent_fields
        .iter()
        .filter(|(name, _)| !NOT_LINES.contains(&name.as_str()))
        .map(|(name, line)| {
            let line = match line.as_str() {
                Some(text) => json!({ "text": text, "by": "guessed" }),
                None => line.clone(),
            };
            (name.clone(), line)
        })
        .collect();
    let entries: Vec<Value> = log.as_array().cloned().unwrap_or_default();
    if lines.is_empty()
        && !NOT_LINES.iter().any(|key| sent(key))
        && entries.is_empty()
        && no_playback.is_null()
        && asks.is_empty()
    {
        return Err(Refusal::new(
            "bad_input",
            "A brief save needs a line in fields, a reply in log or no_playback; send none of them to read the brief.",
        ));
    }
    if let Some(ask_texts) = minimal_ask {
        let mut changes = Changes {
            auto_seeded: true,
            ..Changes::default()
        };
        let existing_asks = asks_of(Some(current));
        for text in &ask_texts {
            let clean = trim_to_limit(text, ASK_LIMIT);
            if !clean.is_empty() && !existing_asks.contains(&clean) {
                changes.ask.push(clean);
            }
        }
        if sent("length")
            && let Ok(next) = (!fields["length"].is_null())
                .then(|| clean_length(&fields["length"]))
                .transpose()
        {
            changes.length = Some(next);
        }
        // Keep any caller-provided shorthand string lines as guessed lines so minimal-intent
        // saves like {ask, about, audience} accept them without quote refusals.
        for (name, line) in &lines {
            if let Some(text) = line["text"].as_str()
                && current["fields"][name]["by"] != "you"
            {
                let clean = trim_to_limit(text, TEXT_LIMIT);
                if !clean.is_empty() {
                    changes.lines.push((
                        name.clone(),
                        Some(json!({ "text": clean, "by": "guessed" })),
                    ));
                }
            }
        }
        let (seeded_lines, seeded_len) =
            seed_from_ask(&trim_to_limit(&ask_texts.join(" "), ASK_LIMIT), None, None);
        for (name, line) in seeded_lines {
            if current["fields"][&name].is_null() && !changes.lines.iter().any(|(k, _)| k == &name)
            {
                changes.lines.push((name, Some(line)));
            }
        }
        if changes.length.is_none()
            && current["length"].is_null()
            && let Some(len) = seeded_len
        {
            changes.length = Some(Some(len));
        }
        return Ok(changes);
    }

    let mut problems: Vec<(String, Refusal)> = Vec::new();
    let bad = |problems: &mut Vec<(String, Refusal)>, place: &str, message: String| {
        problems.push((place.to_string(), Refusal::new("bad_input", message)));
    };
    if !no_playback.is_null()
        && let Some(problem) = text_problem("no_playback", no_playback, REASON_LIMIT)
    {
        bad(
            &mut problems,
            "no_playback",
            format!(
                "{problem} Say why there is no playback: \"just start\" or \"no one can answer\"."
            ),
        );
    }
    let mut changes = Changes::default();
    if sent("length") {
        match (!fields["length"].is_null())
            .then(|| clean_length(&fields["length"]))
            .transpose()
        {
            Ok(next) => {
                let before = current["length"].is_object().then(|| json!({ "seconds": current["length"]["seconds"], "tolerance": current["length"]["tolerance"] }));
                if next != before {
                    changes.length = Some(next);
                }
            }
            Err(message) => bad(&mut problems, "length", message),
        }
    }
    if sent("controls") {
        match crate::controls::controls_change(&fields["controls"], &current["controls"]) {
            Ok(change) => changes.controls = change,
            Err(problem) => problems.push(("controls".into(), problem)),
        }
    }
    if !asks.is_empty() && !ask_none {
        let together = match asks[..] {
            [one] => one.clone(),
            _ => asks
                .iter()
                .flat_map(|ask| {
                    ask.as_array()
                        .cloned()
                        .unwrap_or_else(|| vec![(*ask).clone()])
                })
                .collect(),
        };
        match new_asks(&together, current) {
            Ok(fresh) => changes.ask = fresh,
            Err(problem) => problems.push(("ask".into(), problem)),
        }
    }
    let said = said_by(current, &changes.ask, ask_none, &entries, recorded);
    if let Some(Some(controls)) = &changes.controls
        && let Some(quote) = controls["quote"].as_str()
        && current["controls"]["quote"].as_str() != Some(quote)
        && let Some(problem) = quote_problem("controls.quote", quote, &said)
    {
        problems.push(("controls".into(), problem));
    }
    for (name, line) in &lines {
        let found = line_problems(name, line, &current["fields"][name], &said);
        problems.extend(found.into_iter().map(|problem| (name.clone(), problem)));
    }
    let mut merged_style: Option<Value> = None;
    if sent("style") {
        let saved = current["style"].as_object().map(|_| &current["style"]);
        let checked = crate::style_spec::merge_style(&fields["style"], saved).and_then(|merged| {
            match crate::style_spec::style_problem(&merged, saved, subject) {
                Some(mut problem) => {
                    let shape = ["spine", "signatures", "fonts"];
                    if shape.iter().any(|part| problem.message.contains(part)) {
                        problem.message = format!(
                            "{} For example: {}",
                            problem.message,
                            crate::style_spec::STYLE_EXAMPLE
                        );
                    }
                    Err(problem)
                }
                None => Ok(merged),
            }
        });
        let quote = (fields["style"]["by"] == "you")
            .then(|| fields["style"]["quote"].as_str().map(str::trim))
            .flatten()
            .filter(|q| !q.is_empty());
        let unsaid = quote
            .filter(|quote| current["style"]["quote"].as_str() != Some(*quote))
            .and_then(|quote| quote_problem("style.quote", quote, &said));
        match checked {
            Ok(merged) => merged_style = Some(merged),
            Err(problem) => problems.push(("style".into(), problem)),
        }
        problems.extend(unsaid.map(|problem| ("style".into(), problem)));
    }
    if sent("treatments") && !fields["treatments"].is_null() {
        let sent_t = &fields["treatments"];
        let saved = current["treatments"]
            .as_object()
            .map(|_| &current["treatments"]);
        let asks = crate::treatments::ask_texts(current);
        let mut problem = crate::treatments::treatments_problem(sent_t, saved, origin, &asks)
            .map(|message| Refusal::new("bad_input", message));
        if problem.is_none()
            && picking
            && let Some(quote) = sent_t["quote"].as_str()
            && Some(quote.trim()) != current["treatments"]["picked"]["quote"].as_str()
        {
            problem = quote_problem("treatments.quote", quote, &said);
        }
        match problem {
            Some(problem) => problems.push(("treatments".into(), problem)),
            None => {
                let cleaned = crate::treatments::clean_treatments(sent_t, saved);
                if picking
                    && !sent("idea")
                    && let Some(idea) = crate::treatments::picked_idea(&cleaned)
                {
                    let found = line_problems("idea", &idea, &current["fields"]["idea"], &said);
                    if found.is_empty() {
                        lines.push(("idea".into(), idea));
                    }
                    problems.extend(found.into_iter().map(|problem| ("idea".into(), problem)));
                }
                if Some(&cleaned) != saved {
                    changes.treatments = Some(cleaned);
                }
            }
        }
    }

    if entries.len() > PER_CALL {
        bad(
            &mut problems,
            "log",
            format!(
                "log takes at most {PER_CALL} replies in one call (it has {}); log each reply when it comes.",
                entries.len()
            ),
        );
    }
    let current_rev = rev_of(current);
    for (index, entry) in entries.iter().enumerate() {
        let place = format!("log[{index}]");
        let before = problems.len();
        let Some(obj) = entry.as_object() else {
            bad(
                &mut problems,
                &place,
                format!(
                    "{place} is {{q, a, kind?}}: your question and the person's reply, word for word."
                ),
            );
            continue;
        };
        let extra: Vec<&str> = obj
            .keys()
            .map(String::as_str)
            .filter(|k| !LOG_KEYS.contains(k))
            .collect();
        if let Some(first) = extra.first() {
            problems.push((
                place.clone(),
                Refusal::new(
                    "bad_input",
                    format!(
                        "{place} takes q, a, kind, rev and confirmed, not {}.",
                        extra.join(", ")
                    ),
                )
                .with("didYouMean", closest(first, &LOG_KEYS)),
            ));
        }
        let kind = entry["kind"].as_str().unwrap_or("question");
        if !LOG_KINDS.contains(&kind) {
            bad(
                &mut problems,
                &place,
                format!(
                    "{place}.kind is \"question\" (the default), \"playback\" (their answer to your playback), \"rejected\" (a: text they turned down; it joins style.rejected) or \"passed_on\" (a: their earlier words someone passed on to you; not a reply)."
                ),
            );
        }
        let rejected = kind == "rejected";
        let q_optional = (rejected || kind == "passed_on") && obj.get("q").is_none();
        if !q_optional
            && let Some(problem) = text_problem(&format!("{place}.q"), &entry["q"], Q_LIMIT)
        {
            bad(&mut problems, &place, problem);
        }
        let a_limit = if rejected { REJECTED_LIMIT } else { A_LIMIT };
        if let Some(problem) = text_problem(&format!("{place}.a"), &entry["a"], a_limit) {
            let long = entry["a"]
                .as_str()
                .is_some_and(|a| !a.trim().is_empty() && length(a.trim()) > a_limit);
            let message = if long {
                let fix = if rejected {
                    "Log each turned-down text on its own."
                } else {
                    "Log the part of their reply that answers your question, word for word."
                };
                format!("{problem} {fix}")
            } else {
                problem
            };
            bad(&mut problems, &place, message);
        }
        let rev = &entry["rev"];
        let confirmed = &entry["confirmed"];
        if !rev.is_null() || !confirmed.is_null() {
            if kind != "playback" {
                bad(
                    &mut problems,
                    &place,
                    format!(
                        "{place}: rev and confirmed go with kind:\"playback\" (their answer to your playback)."
                    ),
                );
            }
            if !confirmed.is_null() && !confirmed.is_boolean() {
                bad(
                    &mut problems,
                    &place,
                    format!(
                        "{place}.confirmed is true (they said the playback is right) or false."
                    ),
                );
            }
            if *confirmed == true && rev.is_null() {
                bad(
                    &mut problems,
                    &place,
                    format!(
                        "{place} confirms a playback, so it needs rev: the brief revision you played back (the brief is r{current_rev})."
                    ),
                );
            }
            if !rev.is_null() && !rev.as_u64().is_some_and(|r| r >= 1 && r <= current_rev) {
                let range = match current_rev {
                    0 => "none is saved yet".to_string(),
                    1 => "1".to_string(),
                    n => format!("1 to {n}"),
                };
                bad(
                    &mut problems,
                    &place,
                    format!(
                        "{place}.rev is the brief revision you played back: {range} (it has {rev})."
                    ),
                );
            }
        }
        if problems.len() > before {
            continue;
        }
        let q = entry["q"].as_str().map(str::trim).unwrap_or("");
        let mut reply =
            json!({ "q": q, "a": entry["a"].as_str().unwrap_or("").trim(), "kind": kind });
        if !rev.is_null() || !confirmed.is_null() {
            if !rev.is_null() {
                reply["rev"] = rev.clone();
            }
            reply["confirmed"] = json!(*confirmed == true);
        }
        changes.log.push(reply);
    }
    if let Some((_, first)) = problems.first() {
        let mut refused = first.clone();
        if problems.len() > 1 {
            let also: Vec<&str> = problems[1..]
                .iter()
                .map(|(_, p)| p.message.as_str())
                .collect();
            refused.message = format!(
                "{} Also: {} ({} problems; nothing was saved.)",
                first.message,
                also.join(" "),
                problems.len()
            );
            let names: Map<String, Value> = problems
                .iter()
                .map(|(name, p)| (name.clone(), json!(p.code)))
                .collect();
            refused.details.insert("lines".into(), Value::Object(names));
        } else if !refused.message.contains(RECOVERY_CALL) {
            refused.message.push_str(&format!(" Try: {RECOVERY_CALL}"));
        }
        refused
            .details
            .entry("next".to_string())
            .or_insert_with(|| json!(RECOVERY_CALL));
        return Err(refused);
    }

    // Only real changes raise the revision: a line sent again as it is changes nothing.
    let changed = |name: &str, line: &Value| {
        let before = &current["fields"][name];
        if line.is_null() {
            return !before.is_null();
        }
        let quote = (line["by"] == "you").then(|| line["quote"].as_str().unwrap_or("").trim());
        before.is_null()
            || before["text"].as_str() != line["text"].as_str().map(str::trim)
            || before["by"] != line["by"]
            || before["quote"].as_str() != quote
    };
    let mut order: Vec<&str> = BRIEF_FIELDS.to_vec();
    order.push("about");
    for name in order {
        let Some((_, line)) = lines.iter().find(|(n, _)| n == name) else {
            continue;
        };
        if !changed(name, line) {
            continue;
        }
        let stored = (!line.is_null()).then(|| {
            let by = line["by"].clone();
            let mut kept = json!({ "text": line["text"].as_str().unwrap_or("").trim(), "by": by });
            if by == "you" {
                let quote = line["quote"].as_str().unwrap_or("").trim();
                kept["quote"] = json!(quote);
                if name == "plays_on" {
                    kept["named"] = named_shape(quote).map_or(json!(false), |s| json!(s));
                }
            }
            kept
        });
        changes.lines.push((name.to_string(), stored));
    }
    if let Some(merged) = merged_style {
        let next = Some(crate::style_spec::clean_style(&merged)).filter(|s| !s.is_null());
        let before = current["style"]
            .is_object()
            .then(|| crate::style_spec::clean_style(&current["style"]));
        if next != before {
            changes.style = Some(next);
        }
    }
    changes.ask_none = ask_none && !ask_given(Some(current));
    changes.no_playback = no_playback.as_str().map(|r| r.trim().to_string());
    Ok(changes)
}

/// The shape the person's words name for where it plays (the original's namedShape for a line):
/// "portrait", "landscape" or "square"; None for none or two.
pub(crate) fn named_shape(words: &str) -> Option<&'static str> {
    shape_named(words, false)
}

/// The shape a free reply to a stop names (namedShape with reply): a place word ("phone", "tv")
/// counts only in a place phrase ("for my phone", "on tv"); the shape words count anywhere.
pub(crate) fn named_shape_reply(words: &str) -> Option<&'static str> {
    shape_named(words, true)
}

/// The words that say where it plays rather than the shape itself (PLACE_WORDS).
const PLACE_WORDS: [&str; 13] = [
    "phone",
    "tall",
    "story",
    "stories",
    "reel",
    "reels",
    "shorts",
    "tv",
    "television",
    "desktop",
    "laptop",
    "monitor",
    "cinema",
];

/// True when the text before a place word ends in "for", "on" or "in", with one article between
/// allowed ("for my phone"): the reply pattern's place phrase.
fn in_place_phrase(before: &str) -> bool {
    let word = |token: &str| -> String {
        token
            .rsplit(|c: char| !(c.is_alphanumeric() || c == '_' || c == ':'))
            .next()
            .unwrap_or("")
            .to_string()
    };
    if !before.ends_with(' ') {
        return false;
    }
    let mut tokens = before.trim_end().rsplit(' ');
    let Some(last) = tokens.next() else {
        return false;
    };
    let last = word(last);
    if ["for", "on", "in"].contains(&last.as_str()) {
        return true;
    }
    if !["my", "our", "your", "the", "a", "an"].contains(&last.as_str()) {
        return false;
    }
    tokens
        .next()
        .is_some_and(|prev| ["for", "on", "in"].contains(&word(prev).as_str()))
}

fn shape_named(words: &str, reply: bool) -> Option<&'static str> {
    const SHAPES: [(&str, &[&str]); 3] = [
        (
            "portrait",
            &[
                "vertical", "portrait", "9:16", "9x16", "9 x 16", "4:5", "phone", "tall", "story",
                "stories", "reel", "reels", "shorts",
            ],
        ),
        (
            "landscape",
            &[
                "horizontal",
                "landscape",
                "widescreen",
                "16:9",
                "16x9",
                "tv",
                "television",
                "desktop",
                "laptop",
                "monitor",
                "cinema",
            ],
        ),
        ("square", &["square", "1:1"]),
    ];
    let text = squash(words);
    let edge = |c: Option<char>| c.is_none_or(|c| !(c.is_alphanumeric() || c == '_' || c == ':'));
    let found: Vec<&str> = SHAPES
        .iter()
        .filter(|(_, list)| {
            list.iter().any(|word| {
                text.match_indices(word).any(|(at, hit)| {
                    edge(text[..at].chars().next_back())
                        && edge(text[at + hit.len()..].chars().next())
                        && (!reply || !PLACE_WORDS.contains(word) || in_place_phrase(&text[..at]))
                })
            })
        })
        .map(|(shape, _)| *shape)
        .collect();
    (found.len() == 1).then(|| found[0])
}

/// Saves checked changes into the brief (the original's applyBrief). `fields` is the call's
/// fields, for the treatments save (brief.rs save_treatments), which stores a pick's idea line and
/// style as the original does.
pub fn apply_changes(
    state: &mut AgentState,
    changes: &mut Changes,
    fields: &Value,
    client: Option<&str>,
) -> Result<(), crate::types::AgentError> {
    let mut brief = normalized(state.brief.as_ref());
    let at = Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let client = client.map_or(Value::Null, |c| json!(c));
    let rev = rev_of(&brief);
    if let Some(log) = brief["log"].as_array_mut() {
        for entry in &changes.log {
            let mut kept = entry.clone();
            if kept["rev"].is_null() {
                kept["rev"] = json!(rev);
            }
            kept["client"] = client.clone();
            kept["at"] = json!(at);
            log.push(kept);
        }
        if log.len() > LOG_KEPT {
            let excess = log.len() - LOG_KEPT;
            log.drain(0..excess);
        }
    }
    if !changes.ask.is_empty() {
        let mut asks: Vec<Value> = brief["fields"]["ask"]
            .as_array()
            .map(|l| l.iter().filter(|e| has_text(&e["text"])).cloned().collect())
            .unwrap_or_default();
        asks.extend(
            changes
                .ask
                .iter()
                .map(|text| json!({ "text": text, "at": at })),
        );
        brief["fields"]["ask"] = json!(asks);
    } else if changes.ask_none {
        brief["fields"]["ask"] = json!([{ "none": true, "at": at }]);
    }
    if changes.raises_revision() {
        let keeps_confirmed = is_confirmed(&brief)
            && changes
                .lines
                .iter()
                .all(|(name, _)| name == "idea" || name == "about");
        // The treatments save raises the revision itself and stores a pick's idea and style.
        let raised = changes.treatments.is_some()
            && crate::brief::save_treatments(&mut brief, fields, state.extra.get("origin"))?;
        if !raised {
            brief["rev"] = json!(rev + 1);
        }
        let rev = rev_of(&brief);
        if keeps_confirmed {
            brief["confirmedRev"] = json!(rev);
        }
        for (name, line) in &changes.lines {
            match line {
                Some(line) => {
                    let mut kept = line.clone();
                    kept["rev"] = json!(rev);
                    kept["client"] = client.clone();
                    kept["at"] = json!(at);
                    brief["fields"][name] = kept;
                }
                None => {
                    brief["fields"].as_object_mut().map(|f| f.remove(name));
                }
            }
        }
        match &changes.style {
            Some(Some(style)) => {
                let mut kept = style.clone();
                kept["rev"] = json!(rev);
                kept["client"] = client.clone();
                kept["at"] = json!(at);
                brief["style"] = kept;
            }
            Some(None) => {
                brief.as_object_mut().map(|b| b.remove("style"));
            }
            None => {}
        }
        match &changes.length {
            Some(Some(length)) => {
                let mut kept = length.clone();
                kept["rev"] = json!(rev);
                kept["client"] = client.clone();
                kept["at"] = json!(at);
                brief["length"] = kept;
            }
            Some(None) => {
                brief.as_object_mut().map(|b| b.remove("length"));
            }
            None => {}
        }
    }
    let rev = rev_of(&brief);
    if changes
        .log
        .iter()
        .any(|e| e["confirmed"] == true && e["rev"].as_u64() == Some(rev))
    {
        brief["confirmedRev"] = json!(rev);
    }
    match &changes.controls {
        Some(Some(controls)) => {
            let mut kept = controls.clone();
            kept["client"] = client.clone();
            kept["at"] = json!(at);
            brief["controls"] = kept;
        }
        Some(None) => {
            brief.as_object_mut().map(|b| b.remove("controls"));
        }
        None => {}
    }
    if changes.auto_seeded {
        brief["autoSeeded"] = json!(true);
    }
    if let Some(reason) = &changes.no_playback {
        brief["noPlayback"] = json!({ "reason": reason, "rev": rev, "client": client, "at": at });
    }
    // Text the person turned down joins the style spec's never list (the newest 12 kept).
    let rejected: Vec<String> = changes
        .log
        .iter()
        .filter(|e| e["kind"] == "rejected")
        .filter_map(|e| e["a"].as_str().map(String::from))
        .collect();
    if !rejected.is_empty() {
        if !brief["style"].is_object() {
            brief["style"] = json!({ "wants": [], "avoids": [], "lines": [], "by": "guessed" });
        }
        let mut all: Vec<String> = brief["style"]["rejected"]
            .as_array()
            .map(|l| {
                l.iter()
                    .filter_map(|t| t.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default();
        for text in rejected {
            if !all.contains(&text) {
                all.push(text);
            }
        }
        let cut = all.len().saturating_sub(REJECTED_KEPT);
        changes.rejected_dropped = all[..cut].to_vec();
        brief["style"]["rejected"] = json!(all[cut..]);
    }
    brief["savedAt"] = json!(at);
    state.brief = Some(brief);
    Ok(())
}

// ---- what the brief still needs, and the answers -----------------------------------------------

/// The person's replies as the agent logged them: (count, questions, playbacks, stops).
pub(crate) fn reply_count(state: &AgentState) -> (usize, usize, usize, usize) {
    let log: Vec<&Value> = state
        .brief
        .as_ref()
        .and_then(|b| b["log"].as_array())
        .map(|l| l.iter().filter(|e| e["kind"] != "passed_on").collect())
        .unwrap_or_default();
    let playbacks = log.iter().filter(|e| e["kind"] == "playback").count();
    let rejected = log.iter().filter(|e| e["kind"] == "rejected").count();
    let stops = state
        .stops
        .iter()
        .filter(|round| truthy(&round["answer"]) && !unseen(round))
        .count();
    (
        log.len() + stops,
        log.len() - playbacks - rejected,
        playbacks,
        stops,
    )
}

/// What the brief still lacks: ask first while it is not stored, else about, then each required line.
pub(crate) fn missing_lines(brief: Option<&Value>) -> Vec<String> {
    let mut missing = Vec::new();
    if !ask_given(brief) {
        missing.push("ask".to_string());
    } else if brief.is_none_or(|b| b["fields"]["about"].is_null()) {
        missing.push("about".to_string());
    }
    for name in REQUIRED_FIELDS {
        if brief.is_none_or(|b| b["fields"][*name].is_null()) {
            missing.push((*name).to_string());
        }
    }
    missing
}

fn brief_state(brief: &Value) -> &'static str {
    if is_confirmed(brief) {
        "confirmed"
    } else if truthy(&brief["noPlayback"]) {
        "no playback"
    } else {
        "unconfirmed"
    }
}

/// Status's direction line before any stop (the original's directionLines): the brief's revision,
/// its guessed lines and whether it is confirmed, and the replies used.
pub(crate) fn direction_line(state: &AgentState) -> String {
    let brief = state.brief.as_ref();
    let direction = match brief {
        _ if !has_brief(brief) => "no brief".to_string(),
        Some(b) if !truthy(&b["rev"]) => if truthy(&b["noPlayback"]) {
            "no brief lines, no playback"
        } else {
            "no brief lines"
        }
        .to_string(),
        Some(b) => {
            let guessed = b["fields"].as_object().map_or(0, |fields| {
                fields
                    .values()
                    .filter(|line| line["by"] == "guessed")
                    .count()
            });
            let note = if guessed > 0 {
                format!(" ({guessed} guessed)")
            } else {
                String::new()
            };
            format!("brief r{}{note}, {}", b["rev"], brief_state(b))
        }
        None => "no brief".to_string(),
    };
    let (count, _, _, _) = reply_count(state);
    format!("direction: {direction} \u{b7} replies {count}/{REPLY_LIMIT}")
}

/// The video facts the next step reads: its layers and length, and whether it is built.
pub(crate) struct Video<'a> {
    pub doc: Option<&'a kino_schema::Document>,
    /// The project's picture for a words-only signature (order.rs product_picture).
    pub picture: crate::order::Picture<'a>,
}

impl Video<'_> {
    pub(crate) fn layers(&self) -> usize {
        self.doc
            .map_or(0, |d| d.scenes.iter().map(|s| s.layers.len()).sum())
    }

    fn seconds(&self) -> f64 {
        self.doc.map_or(0.0, |d| {
            d.scenes.iter().map(|s| s.duration).fold(0.0, f64::max)
        })
    }
}

fn question_limit(state: &AgentState, video: &Video) -> usize {
    let brief = state.brief.as_ref();
    if brief.is_some_and(|b| b["controls"]["stops"]["questions"] == "go") {
        return 0;
    }
    let seconds = video.seconds();
    let chosen = seconds > 0.0 && Some(seconds) != state.default_length;
    if chosen && seconds < SHORT_VIDEO_SECONDS {
        1
    } else {
        QUESTION_LIMIT
    }
}

/// The brief call that fills every missing line at once.
fn guess_all(missing: &[String], brief: Option<&Value>) -> Map<String, Value> {
    let mut fields = Map::new();
    let has = |name: &str| missing.iter().any(|m| m == name);
    if has("ask") {
        fields.insert("ask".into(), json!("<their message, pasted whole>"));
    }
    if has("ask") || has("about") {
        let about = if asks_none(brief) {
            json!({ "text": "<the subject>", "by": "guessed" })
        } else {
            json!({ "text": "<the subject>", "by": "you", "quote": "<their words for it>" })
        };
        fields.insert("about".into(), about);
    }
    for name in ASK_ORDER {
        if has(name) {
            let guess = if name == "never" {
                "<only what the person said not to do, or \"none said\">".to_string()
            } else {
                format!("<your guess: {}>", name.replacen('_', " ", 1))
            };
            fields.insert(name.into(), json!(guess));
        }
    }
    fields
}

fn missing_step(missing: &[String]) -> String {
    match missing.first().map(String::as_str) {
        Some("ask") => "save ask and about".to_string(),
        Some("about") => "save about".to_string(),
        _ => format!("guess {}", plural(missing.len(), "missing line")),
    }
}

pub(crate) fn brief_call(fields: Map<String, Value>) -> Value {
    json!({ "tool": "notes", "input": { "action": "brief", "fields": fields } })
}

/// The plan call the build steps lead to (the original's PLAN_CALL).
fn plan_call(stop: Option<&str>) -> Value {
    let steps: Vec<String> = if stop == Some("board") {
        vec![
            "Board a move per shot (edit board)".into(),
            "Ask board (notes checkpoint)".into(),
            "Build the approved board (compose {from:\"board\"})".into(),
            "check {fix:\"auto\"}".into(),
            "look {mode:\"review\"} until every moment is reviewed".into(),
            "Render final".into(),
        ]
    } else {
        let mut steps = vec![
            "Build the whole video in one edit (compose)".to_string(),
            "check {fix:\"auto\"}".to_string(),
        ];
        if let Some(stop) = stop {
            steps.push(format!("Ask {stop} (notes checkpoint)"));
        }
        steps.push("look {mode:\"review\"} until every moment is reviewed".into());
        steps.push("Render final".into());
        steps
    };
    json!({ "tool": "notes", "input": { "action": "set_plan", "steps": steps } })
}

/// What the agent should do next (the original's nextMove): its words and its exact call
/// ({tool, input}), or no call when the next step is building. `stop` is the first stop this video
/// still has to ask. Not ported yet: the footage search, the song search and the blind soundtrack
/// pick (the native app has none of them).
pub(crate) fn next_move(
    state: &AgentState,
    video: &Video,
    stop: Option<&str>,
) -> (String, Option<Value>) {
    let brief = state.brief.as_ref();
    let planned = !state.plan.steps.is_empty();
    let missing = missing_lines(brief);
    let Some(saved) = brief.filter(|_| has_brief(brief)) else {
        if video.layers() == 0 {
            return (
                "new video? save what the person asked for first".into(),
                Some(json!({
                    "tool": "notes",
                    "input": { "action": "brief", "ask": "<what the person asked for>" }
                })),
            );
        }
        let step = if planned {
            "follow the plan"
        } else {
            "a change to this video needs no brief"
        };
        return (step.into(), None);
    };
    let (count, questions, _, _) = reply_count(state);
    let out_of_replies = count >= REPLY_LIMIT;
    let settled = is_settled(saved);
    let built = video
        .doc
        .is_some_and(|doc| crate::order::is_built(state, doc));
    let past_playback = !settled && !out_of_replies && built;
    if !missing.is_empty()
        && !settled
        && !out_of_replies
        && !past_playback
        && questions < question_limit(state, video)
    {
        let step = ASK_ORDER
            .iter()
            .find(|name| missing.iter().any(|m| m == *name))
            .map_or_else(
                || missing_step(&missing),
                |name| format!("ask about {name}, or guess it"),
            );
        return (step, Some(brief_call(guess_all(&missing, brief))));
    }
    if !missing.is_empty() && !past_playback {
        return (
            missing_step(&missing),
            Some(brief_call(guess_all(&missing, brief))),
        );
    }
    // Past a rough first pass, the direction is locked before anything else.
    let layers = video.layers();
    let house = if layers > crate::direction_lock::ROUGH_LAYERS {
        video.picture.house(video.doc)
    } else {
        Vec::new()
    };
    if let Some((step, call)) =
        crate::direction_lock::lock_needed_with_house(state, video.doc, layers, &house)
    {
        return (step, Some(call));
    }
    // Minimal-intent briefs avoid the 5-8 line playback gauntlet while still steering through
    // reference study -> 3-way sound audition (when music is picked/imported) -> A/B/C sketches
    // (wait for the person's pick) -> storyboard approval -> build and remaining Stops checkpoints.
    if crate::order::is_minimal_brief(state) {
        // Only references saved before the first build count: they come before the sketches, the
        // storyboard and the build, unless the person has something to answer.
        let asked = crate::stops::waiting_stop(state).is_some()
            || (state.extra.get("tries").and_then(Value::as_array))
                .is_some_and(|rounds| rounds.iter().any(|round| round["status"] == "waiting"));
        if !asked
            && let Some(first) = video
                .doc
                .and_then(|doc| crate::order::references_first(state, doc))
        {
            let call = json!({ "tool": first.tool, "input": first.input });
            return (first.step, Some(call));
        }
        if video.layers() == 0 {
            let has_music = state
                .extra
                .get("soundtrack")
                .and_then(|s| s.get("candidates"))
                .and_then(Value::as_array)
                .is_some_and(|c| c.iter().any(|x| x["picked"] == true))
                || video.doc.is_some_and(|d| {
                    d.scenes.iter().any(|s| {
                        s.layers.iter().any(|l| {
                            l.layer_type == kino_schema::LayerType::Audio
                                && !l.id.starts_with("sfx-")
                        })
                    })
                });
            let latest_sound = state
                .extra
                .get("tries")
                .and_then(Value::as_array)
                .and_then(|rounds| rounds.iter().rev().find(|r| r["kind"] == "sound"));
            let latest_sketch = state
                .extra
                .get("tries")
                .and_then(Value::as_array)
                .and_then(|rounds| rounds.iter().rev().find(|r| r["kind"] == "sketch"));
            if has_music {
                match latest_sound {
                    None => {
                        if let Some(doc) = video.doc
                            && let Some(order) =
                                crate::order::order_steps_with(state, doc, false, video.picture)
                                    .into_iter()
                                    .next()
                        {
                            let call = json!({ "tool": order.tool, "input": order.input });
                            return (order.step, Some(call));
                        }
                        return (
                            "run 3 sound auditions so the person can pick the audio direction by ear in kino".into(),
                            Some(
                                json!({ "tool": "notes", "input": { "action": "tries", "kind": "sound" } }),
                            ),
                        );
                    }
                    Some(round) if round["status"] == "waiting" => {
                        let round_id = round["id"].as_str().unwrap_or("T1");
                        return (
                            format!(
                                "wait for the person to pick a sound direction in kino ({round_id})"
                            ),
                            Some(
                                json!({ "tool": "notes", "input": { "action": "wait", "id": round_id } }),
                            ),
                        );
                    }
                    Some(_) => {}
                }
            }
            match latest_sketch {
                None => {
                    if let Some(doc) = video.doc
                        && let Some(order) =
                            crate::order::order_steps_with(state, doc, false, video.picture)
                                .into_iter()
                                .next()
                    {
                        let call = json!({ "tool": order.tool, "input": order.input });
                        return (order.step, Some(call));
                    }
                    // Its own ideas first: the sketches the person picks from are the best of them.
                    if let Some((step, call)) = crate::idea_sheet::sketch_step(state, video.doc) {
                        return (step, Some(call));
                    }
                    if let Some(call) = crate::idea_sheet::show_call(state) {
                        return (
                            "show the ideas worth building to the person as clips, for them to pick in kino".into(),
                            Some(call),
                        );
                    }
                    return (
                        "build 3 contrasting 6s sketches for the person to pick in kino".into(),
                        Some(
                            json!({ "tool": "notes", "input": { "action": "tries", "kind": "sketch", "auto": true } }),
                        ),
                    );
                }
                Some(round) if round["status"] == "waiting" => {
                    let round_id = round["id"].as_str().unwrap_or("T1");
                    return (
                        format!("wait for the person to pick a sketch in kino ({round_id})"),
                        Some(
                            json!({ "tool": "notes", "input": { "action": "wait", "id": round_id } }),
                        ),
                    );
                }
                Some(_) => {
                    if stop == Some("board") {
                        if video.doc.is_some_and(|d| d.board.is_some()) {
                            return (
                                "ask the person to approve the storyboard in kino".into(),
                                Some(
                                    json!({ "tool": "notes", "input": { "action": "checkpoint", "id": "board" } }),
                                ),
                            );
                        }
                        return (
                            "save the storyboard and ask the person to approve it".into(),
                            Some(json!({
                                "tool": "edit",
                                "input": { "ops": [{ "op": "board", "music": "<song layer or file>", "shots": [{ "<library {topic:\"op\", name:\"board\"}>": "" }] }] }
                            })),
                        );
                    }
                    return ("build the video (edit compose)".into(), None);
                }
            }
        }
        if let Some(waiting) = crate::stops::waiting_stop(state) {
            return (
                format!(
                    "wait for the person's answer on {} ({})",
                    waiting.id,
                    waiting.kind.as_str()
                ),
                Some(json!({ "tool": "notes", "input": { "action": "wait", "id": waiting.id } })),
            );
        }
        if stop == Some("board") {
            return (
                "ask the person to approve the storyboard in kino".into(),
                Some(
                    json!({ "tool": "notes", "input": { "action": "checkpoint", "id": "board" } }),
                ),
            );
        }
        if let Some(kind) = stop {
            return (
                format!("build on, then ask {kind}"),
                Some(json!({ "tool": "notes", "input": { "action": "checkpoint", "id": kind } })),
            );
        }
        return ("build on".into(), None);
    }
    if !settled && !out_of_replies && !past_playback {
        if saved["autoSeeded"] == true
            && !state
                .extra
                .get("tries")
                .and_then(Value::as_array)
                .is_some_and(|rounds| rounds.iter().any(|r| r["kind"] == "sketch"))
        {
            return (
                "build 3 auto-generated A/B/C sketches to pick a direction".into(),
                Some(
                    json!({ "tool": "notes", "input": { "action": "tries", "kind": "sketch", "auto": true } }),
                ),
            );
        }
        let last = saved["log"]
            .as_array()
            .and_then(|l| l.iter().rev().find(|e| e["kind"] != "passed_on"));
        if let Some(last) = last
            && last["kind"] == "playback"
            && last["confirmed"] != true
            && last["rev"] == saved["rev"]
        {
            let mut fields = Map::new();
            fields.insert(
                "<the line they corrected>".into(),
                json!({ "text": "<their fix>", "by": "you", "quote": "<their words>" }),
            );
            return (
                "save their fix, then play it back".into(),
                Some(brief_call(fields)),
            );
        }
        let q = format!("<the playback you sent, {Q_LIMIT} characters at most>");
        return (
            "play the brief back (5\u{2013}8 lines)".into(),
            Some(
                json!({ "tool": "notes", "input": { "action": "brief", "log": [{ "q": q, "a": "<their reply>", "kind": "playback", "rev": saved["rev"], "confirmed": true }] } }),
            ),
        );
    }
    if let Some(doc) = video.doc
        && let Some(order) = crate::order::order_steps_with(state, doc, true, video.picture)
            .into_iter()
            .next()
    {
        // The stories are written from ideas already seen on real frames, not before them.
        let written = order.tool == "notes" && !built;
        let ideas = written.then(|| crate::idea_sheet::sketch_step(state, video.doc));
        if let Some((step, call)) = ideas.flatten() {
            return (step, Some(call));
        }
        let call = json!({ "tool": order.tool, "input": order.input });
        return (order.step, Some(call));
    }
    if !built && let Some((step, call)) = crate::idea_sheet::sketch_step(state, video.doc) {
        return (step, Some(call));
    }
    // The material against the story, before planning.
    if let Some((step, call)) = video.doc.and_then(|doc| {
        crate::needs::material_step(state, doc, |scene| {
            video.picture.has_speech(doc, state.brief.as_ref(), scene)
        })
    }) {
        return (step, Some(call));
    }
    if stop == Some("board") {
        let ask_board =
            json!({ "tool": "notes", "input": { "action": "checkpoint", "id": "board" } });
        if planned {
            return ("ask board, then follow the plan".into(), Some(ask_board));
        }
        if built {
            let then = if past_playback {
                "; play the brief back then"
            } else {
                ""
            };
            return (format!("ask board, then build on{then}"), Some(ask_board));
        }
        let lead = if settled { "notes" } else { "out of replies:" };
        return (
            format!(
                "{lead} set_plan, board a move per shot (library {{topic:\"moves\"}}), ask board, then build"
            ),
            Some(plan_call(stop)),
        );
    }
    let then = stop.map_or(String::new(), |s| format!(", then ask {s}"));
    if past_playback {
        return (
            format!("build on{then}; play the brief back at your next ask"),
            None,
        );
    }
    if planned {
        return (format!("follow the plan{then}"), None);
    }
    if built {
        return (format!("build on{then}"), None);
    }
    if !settled {
        return (
            format!("out of replies: set_plan, build{then}"),
            Some(plan_call(stop)),
        );
    }
    let step = match stop {
        Some(stop) => format!("notes set_plan, build, then ask {stop}"),
        None => "notes set_plan, then build".to_string(),
    };
    (step, Some(plan_call(stop)))
}

/// The call as the agent types it: `notes {"action":"brief",...}`.
pub(crate) fn call_text(call: &Value) -> String {
    format!(
        "{} {}",
        call["tool"].as_str().unwrap_or("notes"),
        call["input"]
    )
}

/// The facts of a read or save, for programs (the original's briefData): the brief without its
/// log and messages (asks is their count), what is missing, the replies and the next step.
pub(crate) fn brief_data(state: &AgentState, step: &str) -> Value {
    let brief = state.brief.as_ref().map(|saved| {
        let mut shown = saved.clone();
        if let Some(map) = shown.as_object_mut() {
            map.remove("log");
        }
        if !saved["fields"]["ask"].is_null() {
            shown["fields"].as_object_mut().map(|f| f.remove("ask"));
            shown["asks"] = json!(asks_of(Some(saved)).len());
            if asks_none(Some(saved)) {
                shown["askNone"] = json!(true);
            }
        }
        shown
    });
    let (count, questions, playbacks, stops) = reply_count(state);
    let mut data = json!({
        "brief": brief,
        "missing": missing_lines(state.brief.as_ref()),
        "replies": { "count": count, "limit": REPLY_LIMIT, "questions": questions, "playbacks": playbacks, "stops": stops },
        "next": step,
    });
    // The deck: its line and any swaps with their reasons.
    if let Some(deck) = &state.deck {
        data["deck"] =
            json!({ "line": crate::deck_notes::deck_line(deck), "swaps": deck_swaps(deck) });
    }
    data
}

/// The deck's swaps (`deck.swaps`), none when it has none.
fn deck_swaps(deck: &Value) -> Vec<Value> {
    deck["swaps"].as_array().cloned().unwrap_or_default()
}

/// A swap's word as the original prints it (`undefined` when missing).
fn text_or_undefined(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Null => "undefined".to_string(),
        other => other.to_string(),
    }
}

fn line_text(name: &str, line: &Value) -> String {
    if line["by"] == "you" {
        format!(
            "{name}: you said \"{}\"",
            line["quote"].as_str().unwrap_or("")
        )
    } else {
        format!(
            "{name}: guessed \u{2192} {}",
            line["text"].as_str().unwrap_or("")
        )
    }
}

fn length_line(brief: &Value) -> Option<String> {
    let seconds = brief["length"]["seconds"].as_f64().filter(|s| *s > 0.0)?;
    let tolerance = brief["length"]["tolerance"]
        .as_f64()
        .unwrap_or_else(|| ((seconds * 0.02).max(0.5) * 1000.0).round() / 1000.0);
    Some(format!("length: {}", length_words(seconds, tolerance)))
}

/// The answer to notes {action:"brief"} with nothing to save (the original's briefText, without
/// the shape, origin, style, treatments and controls lines).
pub(crate) fn brief_text(state: &AgentState, step: &str) -> String {
    let brief = state.brief.as_ref();
    let missing = missing_lines(brief);
    let Some(saved) = brief.filter(|_| has_brief(brief)) else {
        let save = if asks_none(brief) {
            ""
        } else {
            "ask:\"<their message, pasted whole>\", "
        };
        let note = if !asks_of(brief).is_empty() {
            " Their message is saved (ask).".to_string()
        } else if asks_none(brief) {
            format!(" {ASK_NONE_LINE}.")
        } else {
            String::new()
        };
        return format!(
            "No brief yet \u{b7} replies 0 of {REPLY_LIMIT}. Ask in the chat (library guide direction), then save: notes {{action:\"brief\", fields:{{{save}message:{{text, by:\"you\", quote}}}}, log:[{{q, a}}]}}.{note}\nmissing: {}",
            missing.join(", ")
        );
    };
    let (count, questions, playbacks, stops) = reply_count(state);
    let stops = if stops > 0 {
        format!(", {}", plural(stops, "stop"))
    } else {
        String::new()
    };
    let mut lines = vec![format!(
        "brief r{}, {} \u{b7} replies {count} of {REPLY_LIMIT} ({}, {}{stops})",
        rev_of(saved),
        brief_state(saved),
        plural(questions, "question"),
        plural(playbacks, "playback")
    )];
    for name in BRIEF_FIELDS {
        if saved["fields"][*name].is_object() {
            lines.push(line_text(name, &saved["fields"][*name]));
        }
    }
    if saved["fields"]["about"].is_object() {
        lines.push(line_text("about", &saved["fields"]["about"]));
    }
    let asks = asks_of(brief).len();
    if asks > 0 {
        lines.push(format!("ask: {} saved as typed", plural(asks, "message")));
    } else if asks_none(brief) {
        lines.push(ASK_NONE_LINE.to_string());
    }
    lines.extend(length_line(saved));
    // The deck the brief dealt, and each swap with its reason.
    if let Some(deck) = &state.deck {
        lines.push(crate::deck_notes::deck_line(deck));
        lines.extend(deck_swaps(deck).iter().map(|swap| {
            format!(
                "deck swap: {} \u{2192} {} ({})",
                text_or_undefined(&swap["out"]),
                text_or_undefined(&swap["in"]),
                text_or_undefined(&swap["why"])
            )
        }));
    }
    if let Some(reason) = saved["noPlayback"]["reason"].as_str() {
        lines.push(format!("no playback: {reason}"));
    }
    lines.push(format!(
        "missing: {}",
        if missing.is_empty() {
            "none".to_string()
        } else {
            missing.join(", ")
        }
    ));
    lines.push(format!("step: {step}"));
    lines.join("\n")
}

/// The answer to a save (the original's savedText, without the style, treatments, controls and
/// lock lines): what changed, the count, what is missing and what to do next.
pub(crate) fn saved_text(
    state: &AgentState,
    changes: &Changes,
    step: &str,
    video: &Video,
) -> String {
    let brief = state.brief.clone().unwrap_or_else(|| json!({}));
    let rev = rev_of(&brief);
    let (count_n, questions, _, _) = reply_count(state);
    let count = format!("replies {count_n} of {REPLY_LIMIT}");
    let logged = if changes.log.is_empty() {
        String::new()
    } else {
        let mut kinds: Vec<&str> = Vec::new();
        for entry in &changes.log {
            let kind = entry["kind"].as_str().unwrap_or("question");
            if !kinds.contains(&kind) {
                kinds.push(kind);
            }
        }
        format!(
            "{} logged ({})",
            plural(changes.log.len(), "reply"),
            kinds.join(", ")
        )
    };
    let skipped = changes
        .no_playback
        .as_ref()
        .map_or(String::new(), |r| format!("no playback ({r})"));
    let asked = if !changes.ask.is_empty() {
        format!(
            "ask saved ({} as typed)",
            plural(changes.ask.len(), "message")
        )
    } else if changes.ask_none {
        ASK_NONE_LINE.to_string()
    } else {
        String::new()
    };
    let head = if changes.raises_revision() {
        let mut names: Vec<String> = changes
            .lines
            .iter()
            .map(|(name, line)| {
                let how = match line {
                    None => "removed",
                    Some(l) if l["by"] == "you" => "you said",
                    Some(_) => "guessed",
                };
                format!("{name} ({how})")
            })
            .collect();
        if let Some(style) = &changes.style {
            let how = match style {
                None => "removed",
                Some(s) if s["by"] == "you" => "you said",
                Some(_) => "guessed",
            };
            names.push(format!("style ({how})"));
        }
        if let Some(length) = &changes.length {
            names.push(match length {
                None => "length (removed)".to_string(),
                Some(l) => format!("length ({} s)", l["seconds"]),
            });
        }
        if let Some(treatments) = &changes.treatments {
            let by = treatments["picked"]["by"].as_str().unwrap_or("guessed");
            let how = if by == "you" { "you said" } else { "guessed" };
            names.push(format!("treatments ({how})"));
        }
        [
            format!("brief r{rev} saved: {}", names.join(", ")),
            asked,
            logged,
            skipped,
            count,
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
    } else if !logged.is_empty() || !skipped.is_empty() {
        let first = if logged.is_empty() {
            skipped.clone()
        } else {
            logged.clone()
        };
        let second = if logged.is_empty() {
            String::new()
        } else {
            skipped
        };
        [
            format!("brief r{rev}: {first}"),
            second,
            asked,
            brief_state(&brief).to_string(),
            count,
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" \u{b7} ")
    } else if !asked.is_empty() {
        format!("brief r{rev}: {asked} \u{b7} {count}")
    } else {
        format!("brief r{rev}: no line changed \u{b7} {count}")
    };
    let mut lines = vec![head];
    if changes.length.as_ref().is_some_and(Option::is_some)
        && let Some(line) = length_line(&brief)
    {
        lines.push(format!("{line}; check holds the video to it"));
    }
    // The receipt of a controls save: what they are now, and each step they pass without the person.
    if changes.controls.is_some() {
        lines.push(
            crate::controls::controls_line(&brief["controls"]).unwrap_or_else(|| {
                "controls removed: the person's settings ask every stop again".to_string()
            }),
        );
    }
    if changes.controls.as_ref().is_some_and(Option::is_some)
        && let Some(line) = crate::controls::skipped_line(&brief["controls"], video.seconds())
    {
        lines.push(line);
    }
    if let Some(stale) = changes
        .log
        .iter()
        .find(|e| e["confirmed"] == true && e["rev"].as_u64() != Some(rev))
    {
        lines.push(format!(
            "not confirmed: they answered r{}, and the brief is r{rev} now; play it back again.",
            stale["rev"]
        ));
    }
    if !changes.rejected_dropped.is_empty() {
        let dropped: Vec<String> = changes
            .rejected_dropped
            .iter()
            .map(|t| format!("\"{t}\""))
            .collect();
        lines.push(format!(
            "style.rejected keeps the newest {REJECTED_KEPT}; dropped: {}",
            dropped.join(", ")
        ));
    }
    let missing = missing_lines(Some(&brief));
    lines.push(format!(
        "missing: {}",
        if missing.is_empty() {
            "none".to_string()
        } else {
            missing.join(", ")
        }
    ));
    lines.push(format!("step: {step}"));
    let limit = question_limit(state, video);
    if questions > limit {
        let under = if limit < QUESTION_LIMIT {
            format!(" under {SHORT_VIDEO_SECONDS} s")
        } else {
            String::new()
        };
        lines.push(format!(
            "questions: {questions} so far; the guide asks at most {limit}{under}."
        ));
    }
    if count_n >= REPLY_LIMIT {
        lines.push(format!("replies: {count_n} of {REPLY_LIMIT}; make the remaining calls yourself and say \"my call\"."));
    }
    if let Some(sheet) = pre_action_cheat_sheet(state, video, step) {
        lines.push(sheet);
    }
    lines.join("\n")
}

const BRIEF_CHEAT_SHEET_MAX_CHARS: usize = 1650;

/// Compact pre-action Creative Cheat Sheet appended to `notes {action:"brief"}` saves before the
/// first build (`video.layers() == 0`). Steers palette, open-foundry font pair, and narrative
/// device away from recent `HouseMemory` projects via 6-axis farthest-point repulsion, includes
/// safe contrast/sizing/framing/speech reminders and audio beat/section targets, and stays strictly
/// under ~410 tokens (`BRIEF_CHEAT_SHEET_MAX_CHARS = 1650`).
pub(crate) fn pre_action_cheat_sheet(
    state: &AgentState,
    video: &Video,
    step: &str,
) -> Option<String> {
    if video.layers() > 0 {
        return None;
    }
    let picture = video.picture.picture();
    let song = video.picture.song(state);
    let has_dna = state.extra.contains_key("directionDna");
    if video.doc.is_none() && picture.is_none() && song.is_none() && !has_dna {
        return None;
    }

    let doc_id = video.doc.map_or("project", |d| d.id.as_str());
    let house = video.picture.house(video.doc);
    let novel = crate::deck_variant::choose_novel_direction(
        doc_id,
        &house,
        crate::deck_variant::RECENT_PROJECTS,
    );

    let (canvas_w, canvas_h) = video
        .doc
        .and_then(|d| d.scenes.first())
        .map(|s| (s.width.max(360.0), s.height.max(360.0)))
        .unwrap_or((1920.0, 1080.0));
    let scale = (canvas_h / 1080.0).clamp(0.5, 2.0);
    let disp_min = (64.0 * scale).round() as u32;
    let disp_max = (136.0 * scale).round() as u32;
    let body_min = (26.0 * scale).round().max(20.0) as u32;
    let body_max = (44.0 * scale).round() as u32;
    let margin_x = (canvas_w * 0.05).round() as u32;
    let margin_y = (canvas_h * 0.05).round() as u32;

    let mut lines = Vec::new();
    lines.push("creative cheat sheet (first-try right):".to_string());

    if let Some(pic) = picture {
        lines.push(format!(
            "  media: lead asset '{pic}' | keep face headroom >=10%, safe margin >={margin_x}x{margin_y}px, cut outside spoken words"
        ));
    } else {
        lines.push(format!(
            "  framing: safe margin >={margin_x}x{margin_y}px, keep face headroom >=10%, cut outside spoken words"
        ));
    }

    let dir_dna: Option<kino_schema::dna::DirectionDna> = state
        .extra
        .get("directionDna")
        .and_then(|v| serde_json::from_value(v.clone()).ok());
    let contrast =
        crate::deck_variant::wcag_contrast_ratio(novel.palette.bg_hex, novel.palette.fg_hex);
    if let Some(ref dna) = dir_dna {
        let form = if dna.narrative_form.is_empty() {
            novel.narrative_form
        } else {
            dna.narrative_form.as_str()
        };
        lines.push(format!(
            "  direction: active DirectionDna ({form}, {}) | palette {} bg {} fg {} accent {} (contrast {contrast:.1}:1)",
            dna.world_polarity.as_str(),
            novel.palette.name,
            novel.palette.bg_hex,
            novel.palette.fg_hex,
            novel.palette.accent_hex,
        ));
    } else {
        lines.push(format!(
            "  direction: yours, from the ideas you sketch | if the material gives no colors: {} ({}) bg {} fg {} accent {} (contrast {contrast:.1}:1)",
            novel.palette.name,
            novel.palette.polarity,
            novel.palette.bg_hex,
            novel.palette.fg_hex,
            novel.palette.accent_hex,
        ));
    }

    lines.push(format!(
        "  type: display '{}' {disp_min}-{disp_max}px, body '{}' {body_min}-{body_max}px",
        novel.display_font, novel.body_font
    ));

    if let Some(song) = song {
        let bpm = if song.grid.beat > 0.0 {
            format!("{:.0} BPM", 60.0 / song.grid.beat)
        } else {
            "measured track".to_string()
        };
        let secs: Vec<String> = song
            .sections
            .iter()
            .take(3)
            .map(|s| format!("{} @{:.1}s", s.kind, s.at))
            .collect();
        let sec_note = if secs.is_empty() {
            String::new()
        } else {
            format!(" | targets {}", secs.join(", "))
        };
        lines.push(format!(
            "  audio: {bpm} ({:.1}s){sec_note} | fade out >=0.4s (prevents music_hard_stop)",
            song.seconds
        ));
    }

    lines.push(
        "  avoid: fake UI cards or void text monologues; scale/rotation pivot at layer center (w/2,h/2) (never shift x/y to re-center a zoom); no repeated slow Ken-Burns scale pushes (repetitive_motion), no 4+ same-corner titles (monotone_caption_layout), no wildcard * waivers on off_beat/craft errors."
            .to_string(),
    );
    lines.push(
        "  craft: what people remember is made for this video, from its own subject (effect:\"program\", make_sound), with plain cuts around it; the idea decides the shape, not a standard order of hook, features and end card; footage cuts from saved RefDna (compose {from:\"dna\"}) + real screens."
            .to_string(),
    );

    let (_, call) = next_move(state, video, None);
    let ready_next = call.as_ref().map(call_text).unwrap_or_else(|| {
        if step.contains("compose") {
            "edit {\"ops\":[{\"op\":\"compose\",\"footage\":[\"<clip-id>\"]}]}".to_string()
        } else {
            "notes {\"action\":\"tries\",\"kind\":\"sketch\",\"auto\":true}".to_string()
        }
    });
    // A long call (the idea sheet's) is in the answer's own `next:`, whole.
    if ready_next.len() <= 250 {
        lines.push(format!("  ready next: {ready_next}"));
    }

    let mut out = lines.join("\n");
    if out.len() > BRIEF_CHEAT_SHEET_MAX_CHARS {
        let cut = out
            .char_indices()
            .take_while(|(i, _)| *i < BRIEF_CHEAT_SHEET_MAX_CHARS - 20)
            .last()
            .map(|(i, c)| i + c.len_utf8())
            .unwrap_or(BRIEF_CHEAT_SHEET_MAX_CHARS - 20);
        out.truncate(cut);
        out.push_str("\n  ...");
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn state_with(brief: Value) -> AgentState {
        AgentState {
            brief: Some(brief),
            ..AgentState::default()
        }
    }

    #[test]
    fn a_save_stores_lines_in_fields_and_raises_the_revision_once() {
        let mut state = AgentState::default();
        let input = json!({ "fields": { "ask": "Make a \"Night Bus\" edit for my phone", "message": { "text": "A night bus story", "by": "you", "quote": "Night Bus" }, "plays_on": { "text": "phone", "by": "you", "quote": "for my phone" }, "never": "none said" } });
        let mut changes = brief_changes(&normalized(None), &input, &[], false, None).unwrap();
        apply_changes(&mut state, &mut changes, &input["fields"], Some("cli")).unwrap();
        let brief = state.brief.as_ref().unwrap();
        assert_eq!(brief["rev"], 1);
        assert_eq!(brief["fields"]["message"]["quote"], "Night Bus");
        assert_eq!(brief["fields"]["plays_on"]["named"], "portrait");
        assert_eq!(brief["fields"]["never"]["by"], "guessed");
        assert_eq!(
            brief["fields"]["ask"][0]["text"],
            "Make a \"Night Bus\" edit for my phone"
        );
        assert!(brief.get("message").is_none());
        // Sent again as saved: nothing changes, the revision stays.
        let current = state.brief.clone().unwrap();
        let again = brief_changes(&current, &input, &[], false, None).unwrap();
        assert!(!again.raises_revision() && again.ask.is_empty());
        let mut text = saved_text(
            &state,
            &changes,
            "x",
            &Video {
                doc: None,
                picture: &crate::order::NoFiles,
            },
        );
        text.truncate(text.find('\n').unwrap());
        assert_eq!(
            text,
            "brief r1 saved: message (you said), plays_on (you said), never (guessed) \u{b7} ask saved (1 message as typed) \u{b7} replies 0 of 10"
        );
        // Style and controls are checked as the original checks them, and stored cleaned.
        let bad = json!({ "fields": { "style": { "wants": ["zoomy"], "by": "guessed" }, "controls": { "board": "go" } } });
        let refused = brief_changes(&current, &bad, &[], false, None).unwrap_err();
        assert_eq!(refused.code, "quote_needed");
        assert_eq!(refused.details["lines"]["style"], "bad_input");
        let good = json!({ "fields": { "style": { "wants": ["cut", "cut"], "by": "guessed" }, "controls": { "board": "go", "quote": "Night Bus" } } });
        let mut changes = brief_changes(&current, &good, &[], false, None).unwrap();
        apply_changes(&mut state, &mut changes, &good["fields"], Some("cli")).unwrap();
        let brief = state.brief.as_ref().unwrap();
        assert_eq!(brief["style"]["wants"], json!(["cut"]));
        assert_eq!(brief["controls"]["stops"]["board"], "go");
        let text = saved_text(
            &state,
            &changes,
            "x",
            &Video {
                doc: None,
                picture: &crate::order::NoFiles,
            },
        );
        assert!(
            text.contains("\ncontrols (you): board go\nskipped for this video: board (go on)\n"),
            "{text}"
        );
    }

    #[test]
    fn the_ask_is_kept_beside_or_inside_detailed_fields() {
        let ask = "Cut a skate edit. Keep it raw.";
        let quoted = json!({ "text": "skate", "by": "you", "quote": "Keep it raw" });
        let style = json!({ "wants": ["cut"], "by": "guessed" });
        for input in [
            json!({ "ask": ask, "fields": { "message": quoted, "style": style } }),
            json!({ "ask": [ask], "fields": { "message": quoted, "style": style } }),
            json!({ "ask": ask, "fields": { "ask": ask, "message": quoted, "style": style } }),
            json!({ "ask": "none", "fields": { "ask": ask, "message": quoted } }),
        ] {
            let changes = brief_changes(&normalized(None), &input, &[], false, None)
                .unwrap_or_else(|refused| panic!("{input}: {}", refused.message));
            assert_eq!(changes.ask, [ask], "{input}");
            assert!(!changes.ask_none, "{input}");
        }
        // Two different messages are both kept, in the short form too.
        for fields in [
            json!({ "ask": "For my phone." }),
            json!({ "ask": "For my phone.", "style": style }),
        ] {
            let input = json!({ "ask": ask, "fields": fields });
            let changes = brief_changes(&normalized(None), &input, &[], false, None).unwrap();
            assert_eq!(changes.ask, [ask, "For my phone."], "{input}");
        }
        // ask:"none" beside the fields says the same as inside them.
        let input = json!({ "ask": "none", "fields": { "style": style } });
        let changes = brief_changes(&normalized(None), &input, &[], false, None).unwrap();
        assert!(changes.ask_none && changes.ask.is_empty());
    }

    #[test]
    fn a_quote_they_did_not_say_and_a_bad_line_are_refused_together() {
        let current = normalized(Some(
            &json!({ "rev": 1, "fields": { "ask": [{ "text": "Cut a skate edit. Keep it raw.", "at": "" }] } }),
        ));
        let input = json!({ "fields": { "message": { "text": "skate", "by": "you", "quote": "keep it clean" }, "vibe": "x" } });
        let refused = brief_changes(&current, &input, &[], false, None).unwrap_err();
        assert_eq!(refused.code, "quote_not_said");
        assert!(
            refused.message.starts_with(
                "message.quote is not in anything they said (closest: \"Keep it raw.\")."
            ),
            "{}",
            refused.message
        );
        assert!(
            refused
                .message
                .ends_with("(2 problems; nothing was saved.)")
        );
        assert_eq!(refused.details["lines"]["vibe"], "bad_input");
        // A stop answer counts as their words; no message stored refuses every quote.
        let said = vec!["keep it clean please".to_string()];
        assert!(brief_changes(&current, &json!({ "fields": { "message": { "text": "skate", "by": "you", "quote": "keep it clean" } } }), &said, false, None).is_ok());
        let bare = normalized(None);
        let none = brief_changes(
            &bare,
            &json!({ "fields": { "never": { "text": "no", "by": "you", "quote": "no" } } }),
            &[],
            false,
            None,
        )
        .unwrap_err();
        assert!(none.message.contains("no message of theirs is stored"));
    }

    #[test]
    fn every_limit_a_brief_breaks_comes_in_one_refusal() {
        let current = normalized(Some(
            &json!({ "rev": 1, "fields": { "ask": [{ "text": "Cut a skate edit.", "at": "" }] } }),
        ));
        let long = "x".repeat(400);
        let input = json!({ "fields": {
            "idea": { "text": long, "by": "you", "quote": "make it loud", "why": "no" },
            "style": { "by": "you", "quote": "make it quick", "idea": long,
                "wants": ["whip"],
                "spine": [{ "role": "hook", "from": 0, "to": 3, "purpose": "a question" }],
                "signatures": [{ "beat": 7, "what": long, "source": "a clip", "why": long, "how": "x" }],
                "moments": [{ "tag": "whip", "beat": 9, "what": long }] },
        } });
        let refused = brief_changes(&current, &input, &[], false, None).unwrap_err();
        for part in [
            "idea takes text, by and quote, not why",
            "idea.text is 1",
            "idea.quote is not in anything they said",
            "style.wants: \"whip\"",
            "style.idea is one sentence, 1 to 120 characters (it has 400)",
            "style.signatures[0] is {",
            "style.signatures[0].beat",
            "style.signatures[0].what is 1 to 80 characters (it has 400)",
            "style.signatures[0].why",
            "style.moments[0]",
            "style.moments[0].tag: \"whip\"",
            "style.quote is not in anything they said",
        ] {
            assert!(
                refused.message.contains(part),
                "{part}: {}",
                refused.message
            );
        }
    }

    #[test]
    fn the_next_step_plays_the_brief_back_then_boards_and_follows_the_latest_stop() {
        let mut fields = Map::new();
        fields.insert("ask".into(), json!([{ "text": "a bus edit", "at": "" }]));
        fields.insert("about".into(), json!({ "text": "a bus", "by": "guessed" }));
        for name in REQUIRED_FIELDS {
            fields.insert((*name).into(), json!({ "text": "x", "by": "guessed" }));
        }
        let mut state = state_with(json!({ "rev": 2, "fields": fields, "log": [] }));
        let none = Video {
            doc: None,
            picture: &crate::order::NoFiles,
        };
        let (step, call) = next_move(&state, &none, Some("board"));
        assert_eq!(step, "play the brief back (5\u{2013}8 lines)");
        assert_eq!(call.unwrap()["input"]["log"][0]["rev"], 2);
        let guessed = REQUIRED_FIELDS.len() + 1;
        assert_eq!(
            direction_line(&state),
            format!("direction: brief r2 ({guessed} guessed), unconfirmed \u{b7} replies 0/10")
        );
        state.brief.as_mut().unwrap()["confirmedRev"] = json!(2);
        let (step, call) = next_move(&state, &none, Some("board"));
        assert_eq!(
            step,
            "notes set_plan, board a move per shot (library {topic:\"moves\"}), ask board, then build"
        );
        assert_eq!(
            call.unwrap()["input"]["steps"][1],
            "Ask board (notes checkpoint)"
        );
        // After a stop round, status follows it: a waiting one ends the turn, a passed one goes on.
        state.stops.push(json!({ "id": "C1", "kind": "board", "status": "waiting", "askedAt": "2026-12-17T09:30:00Z", "rev": 4 }));
        let (direction, step, call) = crate::status::status_move(&state, &none, Some("board"));
        assert_eq!(
            direction,
            "direction: C1 board waiting since 09:30 \u{b7} replies 0/10"
        );
        assert_eq!(step, "wait for their answer in kino");
        assert_eq!(call.unwrap()["input"]["action"], "wait");
        state.stops[0]["status"] = json!("approved");
        let (direction, step, _) = crate::status::status_move(&state, &none, None);
        assert_eq!(
            direction,
            "direction: C1 board approved \u{b7} replies 0/10"
        );
        assert_eq!(step, "notes set_plan, then build");
        // Past a rough first pass the direction locks first; then footage is checked against the story.
        let mut doc = kino_schema::create_document();
        let clip = kino_schema::create_layer_with_id(kino_schema::LayerType::Video, "v1");
        doc.scenes[0].layers.push(clip);
        for n in 0..30 {
            let text = format!("t{n}");
            let layer = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, &text);
            doc.scenes[0].layers.push(layer);
        }
        let built = Video {
            doc: Some(&doc),
            picture: &crate::order::NoFiles,
        };
        let (step, call) = next_move(&state, &built, None);
        assert_eq!(step, "lock direction: idea + signature (31 layers built)");
        assert_eq!(call.unwrap()["input"]["fields"]["style"]["by"], "guessed");
        state.brief.as_mut().unwrap()["style"] = json!({ "spine": [{ "role": "hook" }], "fonts": { "display": { "family": "Syne" } }, "waived": "no one is watching" });
        let (step, call) = next_move(&state, &built, None);
        assert_eq!(step, "check material: notes needs");
        assert_eq!(
            call.unwrap()["input"]["items"][0]["what"],
            "<missing piece>"
        );
        state
            .extra
            .insert("needs".into(), json!({ "checked": { "rev": 1 } }));
        assert_eq!(
            next_move(&state, &built, None).0,
            "notes set_plan, then build"
        );
    }

    #[test]
    fn an_old_brief_reads_in_the_original_shape_and_unknown_keys_are_refused() {
        let state = state_with(
            json!({ "rev": 2, "asks": [{ "text": "hi", "at": "" }], "confirmed": true, "noPlayback": "just start", "fields": {} }),
        );
        let brief = normalized(state.brief.as_ref());
        assert_eq!(brief["fields"]["ask"][0]["text"], "hi");
        assert_eq!(brief["confirmedRev"], 2);
        assert_eq!(brief["noPlayback"]["reason"], "just start");
        let refused = unknown_keys(&json!({ "action": "brief", "brief": {}, "why": "x" })).unwrap();
        assert_eq!(
            refused.message,
            "brief takes fields, log and no_playback, not brief; nothing was saved."
        );
        // Top-level ask is now accepted for minimal-intent brief saves.
        assert!(
            unknown_keys(&json!({ "action": "brief", "ask": "Cut a 15s skate reel" })).is_none()
        );
    }

    #[test]
    fn a_length_said_as_a_range_stays_a_range() {
        let read = |text: &str| stated_length(text).map(|(s, t, _)| (s, t));
        let range = Some((35.0, Some(5.0)));
        assert_eq!(read("make it 30 to 40 seconds"), range);
        assert_eq!(read("a 30-40 s trailer"), range);
        assert_eq!(read("between 30 and 40 seconds"), range);
        assert_eq!(read("about 35 s please"), Some((35.0, Some(3.5))));
        assert_eq!(read("under a minute"), Some((30.0, Some(30.0))));
        assert_eq!(read("a 30 s ad"), Some((30.0, None)));
        assert_eq!(read("wait a second"), None);
        let kept = json!({ "seconds": 35, "tolerance": 5 });
        assert_eq!(clean_length(&json!("30-40 s")), Ok(kept.clone()));
        assert_eq!(
            clean_length(&json!({ "from": 30, "to": 40 })),
            Ok(kept.clone())
        );
        assert_eq!(
            length_line(&json!({ "length": kept })).as_deref(),
            Some("length: 30 to 40 s")
        );
    }

    #[test]
    fn minimal_intent_ask_seeds_fields_without_quote_refusal() {
        let mut state = AgentState::default();
        let input = json!({
            "action": "brief",
            "ask": "Make a fast 15s skate reel for phone. No cheesy transitions."
        });
        let mut changes = brief_changes(&normalized(None), &input, &[], false, None)
            .expect("minimal ask should succeed on first try");
        assert!(changes.auto_seeded);
        apply_changes(&mut state, &mut changes, &Value::Null, Some("cli")).expect("apply");
        let brief = state.brief.as_ref().expect("brief");
        assert_eq!(brief["autoSeeded"], true);
        assert_eq!(brief["fields"]["plays_on"]["named"], "portrait");
        assert_eq!(brief["length"]["seconds"], 15.0);
        assert!(
            brief["fields"]["never"]["text"]
                .as_str()
                .unwrap()
                .to_ascii_lowercase()
                .contains("cheesy transitions")
        );
        assert!(missing_lines(Some(brief)).is_empty());

        // Resending via fields.ask also succeeds cleanly without quote refusal.
        let mut state2 = AgentState::default();
        let input2 = json!({
            "action": "brief",
            "fields": { "ask": "Cut a calm YouTube trailer from our product footage" }
        });
        let mut changes2 = brief_changes(&normalized(None), &input2, &[], false, None)
            .expect("fields.ask minimal save");
        apply_changes(&mut state2, &mut changes2, &input2["fields"], Some("cli")).expect("apply2");
        let brief2 = state2.brief.as_ref().expect("brief2");
        assert_eq!(brief2["fields"]["plays_on"]["named"], "landscape");
        assert!(missing_lines(Some(brief2)).is_empty());

        // What the ask rules out is not what the film is made of, and "a video" is not footage.
        let ask = "Make a 20 second video that stands on its own. No footage, no photos: you make \
            every picture and every sound.";
        let (lines, _) = seed_from_ask(ask, None, None);
        let said = |key: &str| {
            let found = lines.iter().find(|(k, _)| k == key).unwrap();
            found.1["text"].as_str().unwrap().to_string()
        };
        assert_eq!(said("made_from"), "made in kino: no footage, no photos");
        assert_eq!(said("never"), "avoid footage, photos");
        let ask = "A 15 s film. No app recording. The name must be on screen by the end.";
        let (lines, _) = seed_from_ask(ask, None, None);
        let made = lines.iter().find(|(k, _)| k == "made_from").unwrap();
        assert_eq!(made.1["text"], "made in kino: no app recording");

        // Conversational "no idea, ..." must not pollute `never`.
        let (conv_lines, _) = seed_from_ask("I have no idea, make a cool trailer", None, None);
        let conv_never = conv_lines.iter().find(|(k, _)| k == "never").unwrap().1["text"]
            .as_str()
            .unwrap();
        assert_eq!(conv_never, "none said (no clashing overlays or clutter)");

        // The form of the film and how to work are no bans; what is seen or heard still is.
        let ask = "A 40 s film in one take. No cut anywhere. No person is available. Don't ask \
            questions. Without any cuts. No people, no drum loops. Don't start with a logo.";
        let (lines, _) = seed_from_ask(ask, None, None);
        let never = lines.iter().find(|(k, _)| k == "never").unwrap();
        assert_eq!(
            never.1["text"],
            "avoid people, drum loops, start with a logo"
        );

        // Unbriefed empty project emits the minimal-intent notes brief ask call (valid JSON).
        let (unbriefed_step, unbriefed_call) = next_move(
            &AgentState::default(),
            &Video {
                doc: None,
                picture: &crate::order::NoFiles,
            },
            None,
        );
        assert!(unbriefed_step.contains("what the person asked for"));
        let unbriefed_call = unbriefed_call.expect("minimal brief call");
        assert_eq!(unbriefed_call["tool"], "notes");
        assert_eq!(unbriefed_call["input"]["action"], "brief");
        assert_eq!(
            unbriefed_call["input"]["ask"],
            "<what the person asked for>"
        );
        let unbriefed_text = call_text(&unbriefed_call);
        let (_, json_part) = unbriefed_text.split_once(' ').expect("verb json");
        assert!(serde_json::from_str::<Value>(json_part).is_ok());

        // Minimal brief on an empty 15s document steers constructively:
        // 1) reference study (library inspire) when < 2 refs saved,
        // 2) A/B/C auto-sketches once refs are saved (or doc is short / None),
        // 3) look try while sketch round is waiting,
        // 4) build (None -> status.rs emits empty_scene_next) once sketch is picked.
        let mut empty_doc = kino_schema::create_document();
        empty_doc.scenes[0].duration = 15.0;
        empty_doc.scenes[0].layers.clear();
        let (ref_step, ref_call) = next_move(
            &state,
            &Video {
                doc: Some(&empty_doc),
                picture: &crate::order::NoFiles,
            },
            Some("board"),
        );
        assert!(ref_step.contains("reference"), "{ref_step}");
        assert_eq!(ref_call.as_ref().unwrap()["tool"], "library");
        assert_eq!(ref_call.unwrap()["input"]["topic"], "inspire");

        // After 2 references are saved, sketch generation is reachable BEFORE the first build.
        let mut with_refs = state.clone();
        with_refs.extra.insert(
            "references".into(),
            json!({ "saved": ["yt:ref1", "yt:ref2"] }),
        );
        let (sketch_step, sketch_call) = next_move(
            &with_refs,
            &Video {
                doc: Some(&empty_doc),
                picture: &crate::order::NoFiles,
            },
            Some("board"),
        );
        // Its own ideas come first: a sheet of them, then the ones worth showing as clips.
        assert!(sketch_step.contains("sketch 4 ideas"), "{sketch_step}");
        let ideas = sketch_call.unwrap();
        assert!(ideas["input"]["ideas"].to_string().contains("12 in all"));
        let mut with_ideas = with_refs.clone();
        with_ideas.extra.insert(
            "ideas".into(),
            json!({ "sheet": 1, "variants": ["V1", "V2", "V3", "V4"] }),
        );
        let (_, show) = next_move(
            &with_ideas,
            &Video {
                doc: Some(&empty_doc),
                picture: &crate::order::NoFiles,
            },
            Some("board"),
        );
        assert_eq!(
            show.unwrap()["input"],
            json!({ "action": "tries", "kind": "sketch", "ideas": ["V1", "V2", "V3"] })
        );

        // Waiting sketch round steers to waiting for the person's pick in kino.
        let mut with_waiting_sketch = with_refs.clone();
        with_waiting_sketch.extra.insert(
            "tries".into(),
            json!([{ "id": "T1", "kind": "sketch", "status": "waiting" }]),
        );
        let (wait_step, wait_call) = next_move(
            &with_waiting_sketch,
            &Video {
                doc: Some(&empty_doc),
                picture: &crate::order::NoFiles,
            },
            None,
        );
        assert!(wait_step.contains("sketch"), "{wait_step}");
        let wait_call = wait_call.unwrap();
        assert_eq!(wait_call["tool"], "notes");
        assert_eq!(wait_call["input"]["action"], "wait");
        assert_eq!(wait_call["input"]["id"], "T1");

        // Once sketch is picked and board stop is open, steers to save/approve storyboard.
        let mut with_picked_sketch = with_refs.clone();
        with_picked_sketch.extra.insert(
            "tries".into(),
            json!([{ "id": "T1", "kind": "sketch", "status": "picked", "pick": "A" }]),
        );
        let (board_step, board_call) = next_move(
            &with_picked_sketch,
            &Video {
                doc: Some(&empty_doc),
                picture: &crate::order::NoFiles,
            },
            Some("board"),
        );
        assert!(board_step.contains("storyboard"), "{board_step}");
        assert!(board_call.is_some());

        // When no board stop blocks, proceeds to build the video.
        let (min_step, min_call) = next_move(
            &with_picked_sketch,
            &Video {
                doc: Some(&empty_doc),
                picture: &crate::order::NoFiles,
            },
            None,
        );
        assert!(min_step.contains("compose"), "{min_step}");
        assert!(min_call.is_none());

        // Without a doc, minimal brief also routes straight to auto A/B/C sketches.
        let (step, call) = next_move(
            &state,
            &Video {
                doc: None,
                picture: &crate::order::NoFiles,
            },
            None,
        );
        assert!(step.contains("sketches"), "{step}");
        assert_eq!(call.unwrap()["input"]["auto"], true);
    }

    #[test]
    fn minimal_brief_with_picked_soundtrack_steers_to_sound_audition_first() {
        let mut state = AgentState::default();
        let input = json!({
            "action": "brief",
            "ask": "Cut a 40s trailer"
        });
        let mut changes =
            brief_changes(&normalized(None), &input, &[], false, None).expect("minimal save");
        apply_changes(&mut state, &mut changes, &input["fields"], Some("cli")).expect("apply");
        state.extra.insert(
            "references".into(),
            json!({ "saved": ["yt:ref1", "yt:ref2"] }),
        );
        state.extra.insert(
            "soundtrack".into(),
            json!({ "candidates": [{ "id": "yt:song1", "picked": true }] }),
        );
        let mut empty_doc = kino_schema::create_document();
        empty_doc.scenes[0].layers.clear();
        empty_doc.scenes[0].duration = 40.0;

        let (step, call) = next_move(
            &state,
            &Video {
                doc: Some(&empty_doc),
                picture: &crate::order::NoFiles,
            },
            Some("board"),
        );
        assert!(step.contains("sound audition"), "{step}");
        let call = call.unwrap();
        assert_eq!(call["tool"], "notes");
        assert_eq!(call["input"]["action"], "tries");
        assert_eq!(call["input"]["kind"], "sound");

        // Waiting sound round pauses for the person's pick in kino before sketches or building.
        state.extra.insert(
            "tries".into(),
            json!([{ "id": "S1", "kind": "sound", "status": "waiting" }]),
        );
        let (wait_step, wait_call) = next_move(
            &state,
            &Video {
                doc: Some(&empty_doc),
                picture: &crate::order::NoFiles,
            },
            Some("board"),
        );
        assert!(wait_step.contains("sound direction"), "{wait_step}");
        let wait_call = wait_call.unwrap();
        assert_eq!(wait_call["tool"], "notes");
        assert_eq!(wait_call["input"]["action"], "wait");
        assert_eq!(wait_call["input"]["id"], "S1");

        // Once sound direction is picked, moves on to its own ideas.
        state.extra.insert(
            "tries".into(),
            json!([{ "id": "S1", "kind": "sound", "status": "picked", "pick": "A" }]),
        );
        let (sketch_step, sketch_call) = next_move(
            &state,
            &Video {
                doc: Some(&empty_doc),
                picture: &crate::order::NoFiles,
            },
            Some("board"),
        );
        assert!(sketch_step.contains("sketch 4 ideas"), "{sketch_step}");
        assert_eq!(sketch_call.unwrap()["tool"], "look");
    }

    #[test]
    fn next_move_routes_house_memory_into_lock_needed_with_house() {
        struct HouseFixture(Vec<kino_store::HouseMemoryRecord>);
        impl crate::order::ProjectReads for HouseFixture {
            fn picture(&self) -> Option<String> {
                None
            }
            fn house(
                &self,
                _doc: Option<&kino_schema::Document>,
            ) -> Vec<kino_store::HouseMemoryRecord> {
                self.0.clone()
            }
        }
        let mut doc = kino_schema::create_document();
        doc.name = "House Test".into();
        doc.scenes[0].duration = 12.0;
        doc.scenes[0].layers.clear();
        for i in 0..32 {
            doc.scenes[0].layers.push(kino_schema::create_layer_with_id(
                kino_schema::LayerType::Text,
                format!("l{i}"),
            ));
        }
        let state = state_with(json!({
            "rev": 1,
            "fields": {
                "ask": [{ "text": "Product launch trailer spot", "at": "" }],
                "about": { "text": "product", "by": "guessed" },
                "message": { "text": "product app trailer", "by": "guessed" },
                "plays_on": { "text": "landscape", "by": "guessed" },
                "made_from": { "text": "clips", "by": "guessed" },
                "look_sound": { "text": "bold", "by": "guessed" },
                "never": { "text": "clutter", "by": "guessed" },
            },
            "style": { "by": "guessed", "idea": "product hero reveal" }
        }));
        let house = HouseFixture(vec![kino_store::HouseMemoryRecord {
            project_id: "prev".into(),
            name: "Prev".into(),
            family: String::new(),
            rev: 1,
            sig_version: 2,
            saved_at: "2026-12-01T00:00:00Z".into(),
            moments: Vec::new(),
            struct_version: None,
            structure: None,
            type_version: Some(1),
            type_sig: Some(json!({ "family": "Sporting Grotesque" })),
            extra: std::iter::once(("fonts".to_string(), json!(["Sporting Grotesque", "Absans"])))
                .collect(),
        }]);
        let (_, call) = next_move(
            &state,
            &Video {
                doc: Some(&doc),
                picture: &house,
            },
            None,
        );
        let display_offer = call.unwrap()["input"]["fields"]["style"]["fonts"]["display"]["family"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            !display_offer.contains("Sporting Grotesque"),
            "recently used Sporting Grotesque should be rotated out: {display_offer}"
        );
        assert!(
            display_offer.contains("Apfel Grotezk"),
            "expected next fresh open-foundry pair Apfel Grotezk in {display_offer}"
        );
    }

    #[test]
    fn minimal_intent_fields_with_shorthand_strings_auto_seeds_and_refusals_give_recovery() {
        let input = json!({
            "action": "brief",
            "fields": {
                "ask": "Cut a calm 15s product teaser for Instagram",
                "about": "Show our new hardware sensor",
                "message": "Built for speed"
            }
        });
        let changes = brief_changes(&normalized(None), &input, &[], false, None)
            .expect("shorthand fields with ask should auto-seed");
        assert!(changes.auto_seeded);
        assert_eq!(
            changes.ask,
            vec!["Cut a calm 15s product teaser for Instagram"]
        );
        let by_name: std::collections::BTreeMap<_, _> = changes
            .lines
            .iter()
            .filter_map(|(k, v)| v.as_ref().map(|val| (k.as_str(), val)))
            .collect();
        assert_eq!(by_name["about"]["text"], "Show our new hardware sensor");
        assert_eq!(by_name["about"]["by"], "guessed");
        assert_eq!(by_name["message"]["text"], "Built for speed");
        assert_eq!(by_name["message"]["by"], "guessed");
        for req in REQUIRED_FIELDS {
            assert!(by_name.contains_key(req), "missing seeded field {req}");
        }

        // Refusals include exact valid-JSON recovery call in details.next (and message on single).
        let bad = json!({ "fields": { "vibe": "punchy" } });
        let refused = brief_changes(&normalized(None), &bad, &[], false, None).unwrap_err();
        assert_eq!(
            refused.details.get("next").and_then(Value::as_str),
            Some(RECOVERY_CALL)
        );
        assert!(
            refused.message.contains(RECOVERY_CALL),
            "{}",
            refused.message
        );

        let unk = unknown_keys(&json!({ "action": "brief", "brief": {} })).unwrap();
        assert_eq!(
            unk.details.get("next").and_then(Value::as_str),
            Some(RECOVERY_CALL)
        );

        // Invalid fields.length must be refused instead of silently dropped.
        let bad_len = json!({
            "action": "brief",
            "ask": "Cut a teaser",
            "fields": { "length": "not-a-number" }
        });
        assert!(
            brief_changes(&normalized(None), &bad_len, &[], false, None).is_err(),
            "invalid fields.length must return an error"
        );
    }

    #[test]
    fn brief_saved_text_includes_compact_pre_action_cheat_sheet_steered_by_house() {
        struct MediaFixture {
            house: Vec<kino_store::HouseMemoryRecord>,
        }
        impl crate::order::ProjectReads for MediaFixture {
            fn picture(&self) -> Option<String> {
                Some("demo-clip.mp4".to_string())
            }
            fn song(&self, _state: &AgentState) -> Option<crate::audio_measure::SongFacts> {
                Some(crate::audio_measure::SongFacts {
                    sections: vec![
                        kino_audio_plan::beats::SongSection {
                            kind: "turn".to_string(),
                            at: 6.4,
                            weight: Some(0.8),
                            bar: Some(4),
                        },
                        kino_audio_plan::beats::SongSection {
                            kind: "drop".to_string(),
                            at: 12.8,
                            weight: Some(1.0),
                            bar: Some(8),
                        },
                    ],
                    seconds: 32.0,
                    whole: false,
                    grid: kino_audio_plan::beats::BarGrid {
                        bar: 2.0,
                        beat: 0.5,
                        downbeat: 0.0,
                    },
                })
            }
            fn house(
                &self,
                _doc: Option<&kino_schema::Document>,
            ) -> Vec<kino_store::HouseMemoryRecord> {
                self.house.clone()
            }
        }

        let mut doc = kino_schema::create_document();
        doc.id = "p-brief-sheet".to_string();
        doc.scenes[0].layers.clear();
        doc.scenes[0].width = 1920.0;
        doc.scenes[0].height = 1080.0;

        let mut prev = kino_store::HouseMemoryRecord {
            project_id: "prev-dark".to_string(),
            name: "Prev Dark".to_string(),
            family: "prev dark".to_string(),
            rev: 1,
            sig_version: 2,
            saved_at: "2026-12-19T10:00:00Z".to_string(),
            moments: Vec::new(),
            struct_version: None,
            structure: None,
            type_version: Some(1),
            type_sig: Some(json!({ "family": "Sporting Grotesque" })),
            extra: Default::default(),
        };
        prev.set_fingerprint(&kino_store::agent_state::HouseFingerprint {
            world_polarity: Some("dark".to_string()),
            primary_bg_hex: Some("#0F1115".to_string()),
            display_fonts: vec!["Sporting Grotesque".to_string()],
            body_fonts: vec!["Absans".to_string()],
            ..kino_store::agent_state::HouseFingerprint::default()
        });

        let mut state = AgentState::default();
        let input = json!({ "action": "brief", "ask": "Make a 20s SaaS launch film" });
        let mut changes = brief_changes(&normalized(None), &input, &[], false, None).unwrap();
        apply_changes(&mut state, &mut changes, &Value::Null, Some("cli")).unwrap();

        let fixture = MediaFixture { house: vec![prev] };
        let video = Video {
            doc: Some(&doc),
            picture: &fixture,
        };
        let text = saved_text(&state, &changes, "build sketches", &video);

        assert!(text.contains("creative cheat sheet"), "{text}");
        assert!(text.contains("demo-clip.mp4"), "{text}");
        assert!(text.contains("120 BPM"), "{text}");
        assert!(text.contains("turn @6.4s"), "{text}");
        assert!(text.contains("drop @12.8s"), "{text}");
        assert!(text.contains("contrast"), "{text}");
        assert!(text.contains("layer center (w/2,h/2)"), "{text}");
        assert!(text.contains("repetitive_motion"), "{text}");
        assert!(text.contains("monotone_caption_layout"), "{text}");
        assert!(text.contains("the idea decides the shape"), "{text}");
        assert!(
            !text.contains("ready next:"),
            "the long ideas call is only in next: {text}"
        );
        // Must steer away from dark polarity and Sporting Grotesque from prev house entry.
        assert!(
            !text.contains("display 'Sporting Grotesque'"),
            "should repel recent display font: {text}"
        );
        let approx_tokens = text.len() / 4;
        assert!(
            approx_tokens < 600,
            "brief saved_text with cheat sheet exceeded 600 tokens: ~{approx_tokens}"
        );
    }
}
