//! Direction-order and storyboard gates. A briefed video finds its idea before building:
//! its first build
//! waits for 2 saved references, each studied (`order_needed`). The storyboard comes before the
//! cut: the first build or the first cut of a briefed video whose board stop is open waits for
//! the board (`board_needed`), and so do its draft renders. The person's own calls pass.
//!
//! After the references: 5 treatments, their pick (treatments.rs) and the signature and spine
//! the pick drafts. The label part reads the moments and `seen` labels kept beside the saved list
//! (references.rs). A words-only signature starts from the project's own picture
//! (product_picture), and the drafted payoff sits on a measured song's drop (song_facts), each read
//! only when that step is next.
//! Plain functions over the document and the agent state; only ProjectFiles reads files.

use kino_schema::{Animation, DashboardSettings, Document, LayerType};
use kino_store::AgentState;
use regex_lite::Regex;
use serde_json::{Value, json};
use std::collections::BTreeSet;
use std::sync::LazyLock;

use crate::stops::StopStatus;
use crate::types::{CallerContext, ToolResponse};

const REFERENCES_WANTED: usize = 2;
/// Results of the one search that must be read (a study or a look) before the first save.
const COMPARE_READ: usize = 3;
const SUBJECT_SLOT: &str = "<who or what it is about>";
const REFERENCE_SKIP_UNDER: f64 = crate::references::REFERENCE_SKIP_UNDER;
/// The brief lines whose quoted names fill the first reference search.
const NAMED_LINES: [&str; 3] = ["message", "made_from", "look_sound"];
const MAX_NAMED: usize = 3;
const SEARCH_LIMIT: usize = 100;
const NAME_LIMIT: usize = 40;
const ASK_STEP: &str = "save their message (ask)";

/// One open part of the order: its words, its exact call (tool and input), the same search
/// without the song (`alt`) and the saved references still to study (`refs`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Step {
    pub step: String,
    pub tool: &'static str,
    pub input: Value,
    pub alt: Option<Value>,
    pub refs: Vec<String>,
    /// The label step's moments still to label, per reference (the original's `left`).
    pub left: Vec<(String, Vec<f64>)>,
}

impl Step {
    fn new(step: impl Into<String>, tool: &'static str, input: Value) -> Self {
        Self {
            step: step.into(),
            tool,
            input,
            alt: None,
            refs: Vec::new(),
            left: Vec::new(),
        }
    }

    fn next_call(&self) -> Value {
        json!({ "tool": self.tool, "input": self.input })
    }
}

fn call_text(tool: &str, input: &Value) -> String {
    format!("{tool} {input}")
}

/// A brief was saved: a revision, a reply or no_playback (the original's hasBrief). Stricter than
/// any field being set: a stored ask alone makes no brief.
pub(crate) fn brief_saved(state: &AgentState) -> bool {
    let Some(brief) = state.brief.as_ref() else {
        return false;
    };
    brief["rev"].as_f64().is_some_and(|rev| rev != 0.0)
        || brief["log"].as_array().is_some_and(|log| !log.is_empty())
        || truthy(&brief["noPlayback"])
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_some_and(|n| n != 0.0),
        Value::String(s) => !s.is_empty(),
        _ => true,
    }
}

/// The person's message is stored, or ask:"none" says there is none on purpose.
fn ask_given(state: &AgentState) -> bool {
    let brief = crate::brief::load_brief(state);
    brief.ask_none || brief.asks.iter().any(|ask| !ask.text.trim().is_empty())
}

/// What the order reads from a video: its length (the longest scene's) and its layers.
fn seconds_of(doc: &Document) -> f64 {
    doc.scenes
        .iter()
        .map(|scene| scene.duration)
        .fold(0.0, f64::max)
}

fn layers_of(doc: &Document) -> usize {
    doc.scenes.iter().map(|scene| scene.layers.len()).sum()
}

/// Built, checked and looked at: the original's isBuilt.
pub(crate) fn is_built(state: &AgentState, doc: &Document) -> bool {
    layers_of(doc) > 0
        && state.checked.as_ref().is_some_and(|c| truthy(&c["rev"]))
        && state.extra.get("lastLook").is_some_and(truthy)
}

fn waived(doc: &Document, code: &str) -> bool {
    doc.check_waivers
        .iter()
        .flatten()
        .any(|waiver| waiver.code == code && waiver.target == "*")
}

/// The things a brief names in quotes ("...", curly double quotes, '...' or curly single
/// quotes), 2 to 40 characters each, in order and without repeats.
pub(crate) fn named_things(state: &AgentState) -> Vec<String> {
    let brief = crate::brief::load_brief(state);
    let mut names: Vec<String> = Vec::new();
    for field in NAMED_LINES {
        let Some(line) = brief.fields.get(field) else {
            continue;
        };
        if line.text.trim().is_empty() {
            continue;
        }
        for found in quoted(&line.text) {
            let name: String = found
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .chars()
                .take(NAME_LIMIT)
                .collect();
            let lower = name.to_lowercase();
            if name.chars().count() >= 2 && !names.iter().any(|have| have.to_lowercase() == lower) {
                names.push(name);
            }
        }
    }
    names
}

/// Extracts quoted runs from a line: a quote at the start or after
/// a space or "(", closed by its pair within 2 to 40 characters; a straight single quote also
/// needs the end, a space or punctuation after it (so "it's" is no quote).
fn quoted(text: &str) -> Vec<String> {
    let chars: Vec<char> = text.chars().collect();
    let mut found = Vec::new();
    let mut i = 0;
    while i < chars.len() {
        let opens = i == 0 || chars[i - 1].is_whitespace() || chars[i - 1] == '(';
        let close = match chars[i] {
            '"' => Some('"'),
            '\u{201C}' => Some('\u{201D}'),
            '\'' => Some('\''),
            '\u{2018}' => Some('\u{2019}'),
            _ => None,
        };
        if let (true, Some(close)) = (opens, close)
            && let Some(end) = chars[i + 1..].iter().position(|c| *c == close)
        {
            let inside = &chars[i + 1..i + 1 + end];
            let after = chars.get(i + 2 + end);
            let ends_well =
                close != '\'' || after.is_none_or(|c| c.is_whitespace() || ".,;:!?)".contains(*c));
            if (2..=NAME_LIMIT).contains(&inside.len()) && ends_well {
                found.push(inside.iter().collect());
                i += end + 2;
                continue;
            }
        }
        i += 1;
    }
    found
}

/// The brief's `about` quote cut to whole words within 40 characters; "" when there is none.
fn about_words(state: &AgentState) -> String {
    let brief = crate::brief::load_brief(state);
    let quote = brief
        .about
        .as_ref()
        .or_else(|| brief.fields.get("about"))
        .and_then(|line| line.quote.clone())
        .unwrap_or_default();
    let mut text = String::new();
    for word in quote.split_whitespace() {
        let longer = if text.is_empty() {
            word.to_string()
        } else {
            format!("{text} {word}")
        };
        if longer.chars().count() > NAME_LIMIT {
            break;
        }
        text = longer;
    }
    text
}

static LINK_OR_ID: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)^(?:https?:|www\.|yt:)|youtu\.?be").unwrap());
static SONG_NOISE: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)\b(?:official|lyrics?|audio|video|music video|hd|hq|4k|topic|reupload|re-upload)\b",
    )
    .unwrap()
});
static BRACKETED: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"[(\[{][^)\]}]*[)\]}]").unwrap());
/// Words that name the kind of edit in the person's message ("a fan edit", "a launch trailer").
static EDIT_KINDS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:fan edit|edit|amv|mmv|montage|trailer|teaser|tribute|promo|reel|lyric video|music video|explainer|recap|highlights?)\b").unwrap()
});

fn squashed(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The song this video is about, in the person's words (the original's songTitleOf): the picked
/// soundtrack candidate the person named (its title when they gave a link or an id). The agent
/// state keeps the candidates as the original stores them (`soundtrack.candidates`); "" without one.
pub(crate) fn song_title(state: &AgentState) -> String {
    let candidates = state
        .extra
        .get("soundtrack")
        .and_then(|s| s["candidates"].as_array());
    let named = candidates.and_then(|list| {
        list.iter()
            .find(|entry| truthy(&entry["picked"]) && truthy(&entry["named"]))
    });
    let Some(named) = named else {
        return String::new();
    };
    let words = match &named["named"] {
        Value::String(text) => text.clone(),
        other => other.to_string(),
    };
    if LINK_OR_ID.is_match(words.trim()) {
        named["title"].as_str().unwrap_or("").to_string()
    } else {
        words
    }
}

/// The first reference search and its twin without the song.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Searches {
    pub search: String,
    pub without_song: Option<String>,
}

/// The first reference search words (the original's referenceSearches): who or what the video is
/// about (the brief's quoted names, at most 3, else the person's subject words, else a slot for
/// the agent), the song's title when there is one, and "edit". None when it names nothing and has
/// no song (the step keeps its open placeholder); `without_song` only when there is a song.
pub(crate) fn reference_searches(state: &AgentState, song_title: &str) -> Option<Searches> {
    let song = if LINK_OR_ID.is_match(song_title.trim()) {
        String::new()
    } else {
        let plain = BRACKETED.replace_all(song_title, " ");
        squashed(&SONG_NOISE.replace_all(&plain, " "))
            .chars()
            .take(60)
            .collect()
    };
    let mut named = named_things(state);
    if named.is_empty() {
        let subject = about_words(state);
        if !subject.is_empty() {
            named.push(subject);
        }
    }
    let song_lower = song.to_lowercase();
    named.retain(|name| !song_lower.contains(&name.to_lowercase()));
    named.truncate(MAX_NAMED);
    if named.is_empty() && song.is_empty() {
        return None;
    }
    let join = |with_song: bool| {
        let mut kept = if named.is_empty() {
            vec![SUBJECT_SLOT.to_string()]
        } else {
            named.clone()
        };
        let words = |kept: &[String]| {
            let mut all = kept.to_vec();
            if with_song && !song.is_empty() {
                all.push(song.clone());
            }
            all.push("edit".to_string());
            all.join(" ")
        };
        while words(&kept).chars().count() > SEARCH_LIMIT && kept.len() > 1 {
            kept.pop();
        }
        words(&kept).chars().take(SEARCH_LIMIT).collect::<String>()
    };
    Some(Searches {
        search: join(true),
        without_song: (!song.is_empty()).then(|| join(false)),
    })
}

/// One kept search: its kind, words and result ids (the original's state.refSearches entries).
fn search_key(one: &Value) -> String {
    let kind = one["kind"].as_str().unwrap_or("videos");
    let query = match &one["query"] {
        Value::String(text) => text.clone(),
        Value::Null => String::new(),
        other => other.to_string(),
    };
    format!("{kind}|{}", squashed(&query).to_lowercase())
}

fn ids_of(one: &Value) -> Vec<String> {
    one["ids"]
        .as_array()
        .map(|ids| {
            ids.iter()
                .filter_map(|id| id.as_str().map(String::from))
                .collect()
        })
        .unwrap_or_default()
}

/// The subject words the agent typed in place of the slot in the first search, or "".
fn typed_subject(filled: Option<&str>, sent: Option<&str>) -> String {
    let (Some(filled), Some(sent)) = (filled, sent) else {
        return String::new();
    };
    let Some(at) = filled.find(SUBJECT_SLOT) else {
        return String::new();
    };
    let tail = filled[at + SUBJECT_SLOT.len()..].to_lowercase();
    let words = squashed(sent);
    if sent.is_empty() || !words.to_lowercase().ends_with(&tail) {
        return String::new();
    }
    let keep = words.chars().count().saturating_sub(tail.chars().count());
    words
        .chars()
        .take(keep)
        .collect::<String>()
        .trim()
        .to_string()
}

/// The second search (the original's compareSearch), as library input: the filled search without
/// the song, or with it, then the subject with the kind of edit the message names, then the first
/// search as Shorts for a vertical video; the first not run yet. With every one run, words to fill.
fn compare_search(state: &AgentState, song: &str, ran: &[Value], vertical: bool) -> Value {
    let done: BTreeSet<String> = ran.iter().map(search_key).collect();
    let found = reference_searches(state, song);
    let first_query = ran.first().and_then(|one| one["query"].as_str());
    let typed = typed_subject(found.as_ref().map(|f| f.search.as_str()), first_query);
    let subject = named_things(state).into_iter().next().unwrap_or_else(|| {
        let about = about_words(state);
        if about.is_empty() {
            typed.clone()
        } else {
            about
        }
    });
    let brief = crate::brief::load_brief(state);
    let message = brief
        .fields
        .get("message")
        .map(|line| line.text.clone())
        .unwrap_or_default();
    let kind = EDIT_KINDS
        .find(&message)
        .map(|found| found.as_str().to_lowercase());
    let first = first_query
        .map(String::from)
        .or_else(|| found.as_ref().map(|f| f.search.clone()));
    let filled = |words: Option<&str>| -> Option<String> {
        let words = words?;
        if words.contains(SUBJECT_SLOT) {
            (!typed.is_empty()).then(|| words.replace(SUBJECT_SLOT, &typed))
        } else {
            (!words.is_empty()).then(|| words.to_string())
        }
    };
    let who = if subject.is_empty() { &typed } else { &subject };
    let mut options: Vec<(String, Option<&str>)> = Vec::new();
    options
        .extend(filled(found.as_ref().and_then(|f| f.without_song.as_deref())).map(|s| (s, None)));
    options.extend(filled(found.as_ref().map(|f| f.search.as_str())).map(|s| (s, None)));
    if let Some(kind) = &kind
        && !who.is_empty()
    {
        options.push((format!("{who} {kind}"), None));
    }
    if vertical
        && let Some(first) = &first
        && !first.is_empty()
        && !first.contains(SUBJECT_SLOT)
    {
        options.push((first.clone(), Some("shorts")));
    }
    let next = options.into_iter().find(|(search, kind)| {
        let mut one = json!({ "query": search });
        if let Some(kind) = kind {
            one["kind"] = json!(kind);
        }
        !done.contains(&search_key(&one))
    });
    match next {
        Some((search, Some(kind))) => json!({ "topic": "inspire", "search": search, "kind": kind }),
        Some((search, None)) => json!({ "topic": "inspire", "search": search }),
        None => {
            let who = if who.is_empty() { "the subject" } else { who };
            json!({ "topic": "inspire", "search": format!("<{who} plus other words: the song, the kind of edit, or where its makers post>") })
        }
    }
}

/// How many results of a search must be read before a save: 3, or all when it found fewer.
pub(crate) fn compare_need(ids: &[String]) -> usize {
    COMPARE_READ.min(ids.len())
}

/// The agent's searches the compare step counts: not sounds, not a link or an id, no repeat.
fn distinct_searches(state: &AgentState) -> Vec<Value> {
    let mut distinct: Vec<Value> = Vec::new();
    let kept = state.extra.get("refSearches").and_then(Value::as_array);
    for one in kept.into_iter().flatten() {
        let query = one["query"].as_str().unwrap_or("");
        if one["kind"] == "sounds"
            || LINK_OR_ID.is_match(query)
            || distinct
                .iter()
                .any(|have| search_key(have) == search_key(one))
        {
            continue;
        }
        distinct.push(one.clone());
    }
    distinct
}

/// The studies an agent read (the original's state.read) and the references it studied.
pub(crate) fn read_ids(state: &AgentState) -> BTreeSet<String> {
    let mut read: BTreeSet<String> = state
        .extra
        .get("read")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|id| id.as_str().map(String::from))
        .collect();
    read.extend(crate::references::saved_refs(state).studied);
    read
}

/// The compare part of the order (the original's compareStep), before the first save: while the
/// project ran one search and read fewer than 3 of its results, a second search with other words.
/// None for no brief, a video under 5 s, a waived reference check, a saved reference, no kept
/// search, or a later search that brought back a result the first did not. Also the first
/// search's result ids, for the save gate.
pub(crate) fn compare_step(state: &AgentState, doc: &Document) -> Option<(Step, Vec<String>)> {
    if !brief_saved(state) || seconds_of(doc) < REFERENCE_SKIP_UNDER || waived(doc, "reference") {
        return None;
    }
    let distinct = distinct_searches(state);
    if !crate::references::saved_refs(state).saved.is_empty() || distinct.is_empty() {
        return None;
    }
    let (first, later) = distinct.split_first()?;
    let first_ids = ids_of(first);
    if later
        .iter()
        .any(|one| ids_of(one).iter().any(|id| !first_ids.contains(id)))
    {
        return None;
    }
    let read = read_ids(state);
    let count = first_ids.iter().filter(|id| read.contains(*id)).count();
    let need = compare_need(&first_ids);
    if count >= need {
        return None;
    }
    let vertical = doc
        .scenes
        .iter()
        .find(|scene| !scene.is_component)
        .is_some_and(|scene| scene.height > scene.width);
    let input = compare_search(state, &song_title(state), &distinct, vertical);
    let step = Step::new(
        format!("compare: search again ({count} of {need} read)"),
        "library",
        input,
    );
    Some((step, first_ids))
}

/// The save gate's compare refusal: an agent's new save of a result of its one search, before it
/// compared (a second search, or 3 of the results read). The message and the call that fixes it.
pub(crate) fn compare_refusal(
    state: &AgentState,
    doc: &Document,
    id: &str,
) -> Option<(String, Value)> {
    let from_search = state
        .extra
        .get("refSearches")
        .and_then(Value::as_array)
        .is_some_and(|list| list.iter().any(|one| ids_of(one).iter().any(|i| i == id)));
    if !from_search {
        return None;
    }
    let (compare, _) = compare_step(state, doc)?;
    let read = read_ids(state);
    let kept = state.extra.get("refSearches").and_then(Value::as_array)?;
    let ids = kept
        .iter()
        .map(ids_of)
        .find(|ids| ids.iter().any(|i| i == id))?;
    let need = compare_need(&ids);
    let done = ids.iter().filter(|one| read.contains(*one)).count();
    let unread: Vec<String> = ids
        .iter()
        .filter(|one| !read.contains(*one))
        .take(2)
        .map(|one| format!("library {{topic:\"inspire\", name:\"{one}\"}}"))
        .collect();
    let listed = if unread.is_empty() {
        String::new()
    } else {
        format!(" ({})", unread.join(", "))
    };
    let message = format!(
        "{} first: nothing was compared yet ({done} of {need} results read, and no second search with results of its own). Search again with other words, or read {need} of the results{listed}; or choose the 2 that fit this edit and save both in one call: name:\"save {id} yt:<id>\".",
        call_text(compare.tool, &compare.input)
    );
    Some((message, compare.next_call()))
}

/// True when the brief was created via minimal intent (`autoSeeded: true`).
pub(crate) fn is_minimal_brief(state: &AgentState) -> bool {
    state
        .brief
        .as_ref()
        .is_some_and(|b| b.get("autoSeeded").and_then(Value::as_bool) == Some(true))
}

/// The references step of a briefed video that has built nothing yet: only references saved before
/// the first build count for the final render, so it comes before sketches, the storyboard and the
/// build. A search, then one call that saves the two it chose. None once 2 are saved, after the
/// first build, under 5 s or with references waived.
pub(crate) fn references_first(state: &AgentState, doc: &Document) -> Option<Step> {
    let saved = crate::references::saved_refs(state).saved;
    if !brief_saved(state)
        || saved.len() >= REFERENCES_WANTED
        || state.extra.contains_key("firstBuild")
        || seconds_of(doc) < REFERENCE_SKIP_UNDER
        || waived(doc, "reference")
    {
        return None;
    }
    let left = REFERENCES_WANTED - saved.len();
    let plural = if left == 1 { "" } else { "s" };
    let found: Vec<String> = distinct_searches(state)
        .iter()
        .rev()
        .flat_map(ids_of)
        .filter(|id| !saved.contains(id))
        .take(left)
        .collect();
    if found.len() == left {
        return Some(Step::new(
            format!(
                "save the {left} reference{plural} that fit this edit best, before the first build (later ones do not count)"
            ),
            "library",
            crate::references::save_input(&found),
        ));
    }
    let search = reference_searches(state, &song_title(state))
        .map_or_else(|| "<an edit like yours>".to_string(), |found| found.search);
    Some(Step::new(
        format!(
            "find {left} reference{plural} and save them before the first build (later ones do not count)"
        ),
        "library",
        json!({ "topic": "inspire", "search": search }),
    ))
}

/// The parts of the order still open, without the person's message: find 2 references, then
/// study each of the first 2 saved. None for a video without a saved brief, under 5 s, or whose
/// references are waived. For minimal-intent (`autoSeeded`) briefs, surfaces only the constructive
/// reference-study step (never the regex `seen` labeling or 9-field treatment compliance gauntlet),
/// while `refuse_out_of_order` keeps `edit` unblocked.
fn open_parts(state: &AgentState, doc: &Document, picture: Picture) -> Vec<Step> {
    if !brief_saved(state) || seconds_of(doc) < REFERENCE_SKIP_UNDER {
        return Vec::new();
    }
    if is_minimal_brief(state) {
        if waived(doc, "reference") {
            return Vec::new();
        }
        return references_first(state, doc).into_iter().collect();
    }
    let mut open = if waived(doc, "reference") {
        Vec::new()
    } else {
        let compare = compare_step(state, doc).map(|(step, _)| step);
        compare.into_iter().chain(reference_parts(state)).collect()
    };
    if !waived(doc, "treatments") {
        open.extend(treatment_part(state, doc, picture));
    }
    open
}

/// The `notes {action:"brief", fields}` call.
fn brief_call(fields: Value) -> Value {
    json!({ "action": "brief", "fields": fields })
}

/// One empty treatment, each placeholder naming its length limit.
fn treatment_placeholder() -> Value {
    use crate::treatments::limit;
    let most = |key: &str| format!("; {} characters at most>", limit(key));
    json!({
        "idea": format!("<the story in one line, from this material; {} characters at most>", limit("idea")),
        "who": format!("<whose want or fear drives it: a person, a crew, a viewer, a thing{}", most("who")),
        "tension": format!("<what they want, fear or wonder before the turn{}", most("tension")),
        "turn": format!("<the on-screen moment it flips{}", most("turn")),
        "move": format!("<the signature move{}", most("move")),
        "ending": format!("<the last image, from this material{}", most("ending")),
        "type": format!("<the type and how it appears, from the references you studied{}", most("type")),
        "p": "<0 to 1: how typical the story is>",
        "source": format!("<the file or screen the move uses, and the moment{}", most("source")),
    })
}

/// The beats the build waits for, the drafted spine's roles and their shares of the runtime.
const STORY_ROLES: [&str; 3] = ["problem", "turn", "payoff"];
const IDEA_SPINE: [&str; 6] = ["hook", "problem", "turn", "signature", "payoff", "end"];
const SPINE_SHARES: [(f64, f64); 6] = [
    (0.0, 0.1),
    (0.1, 0.3),
    (0.3, 0.45),
    (0.45, 0.7),
    (0.7, 0.9),
    (0.9, 1.0),
];

fn has_purpose(spine: &[Value], role: &str) -> bool {
    spine.iter().any(|beat| {
        beat["role"] == role
            && beat["purpose"]
                .as_str()
                .is_some_and(|p| !p.trim().is_empty())
    })
}

/// A number as the original prints it: whole numbers without ".0".
fn plain_number(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 1e15 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

/// Where the drafted payoff goes on a measured song: the payoff
/// fit_music chooses for it over the same length (songPayoff), when that leaves the end its
/// tenth; 0 without a song.
fn drop_payoff(song: Option<&crate::audio_measure::SongFacts>, total: f64) -> f64 {
    let payoff = song.map_or(0.0, |song| {
        let grid = &song.grid;
        kino_audio_plan::music::song_payoff(
            &song.sections,
            song.seconds,
            song.whole,
            grid.bar,
            grid.beat,
            grid.downbeat,
            total,
            None,
        )
        .payoff
    });
    if payoff > 0.0 && payoff < 0.9 * total {
        payoff
    } else {
        0.0
    }
}

/// The spine drafted from the pick (the original's draftSpine): with none saved, the 6 idea beats
/// over the video's seconds (30 when unknown), told by the pick's who, tension, turn and ending; a
/// saved spine kept, each missing story beat put after the last saved beat before it. With a
/// measured song the payoff sits where fit_music will put its drop (songPayoff over this same
/// length) and the beats before it scale to fit. Also where each saved beat moved to.
fn draft_spine(
    saved: &[Value],
    entry: &Value,
    seconds: Option<f64>,
    subject: bool,
    song: Option<&crate::audio_measure::SongFacts>,
) -> (Vec<Value>, Vec<usize>) {
    let total = seconds
        .filter(|s| s.is_finite() && *s > 0.0)
        .unwrap_or(30.0);
    let on_drop = drop_payoff(song, total);
    let share_of = |role: &str, (from, to): (f64, f64)| match role {
        _ if on_drop <= 0.0 => (from, to),
        "payoff" => (on_drop / total, 0.9),
        "end" => (from, to),
        _ => (from * on_drop / (0.7 * total), to * on_drop / (0.7 * total)),
    };
    let at = |share: f64| plain_number((share * total * 10.0).round() / 10.0);
    let text = |key: &str| entry[key].as_str().filter(|t| !t.is_empty());
    let drafted = |role: &str| {
        let index = IDEA_SPINE.iter().position(|r| *r == role).unwrap_or(0);
        let (from, to) = share_of(role, SPINE_SHARES[index]);
        let purpose = match role {
            "hook" => text("who").map(|who| {
                if !subject {
                    format!("<the first image of {who}'s story>")
                } else if crate::order::viewer_who(who) {
                    "<the first shot of the subject's story>".to_string()
                } else {
                    format!("<the first shot of {who}'s story>")
                }
            }),
            "problem" => text("tension").map(String::from),
            "turn" => text("turn").map(String::from),
            "payoff" => Some("<what the turn pays off>".to_string()),
            "end" => text("ending").map(String::from),
            _ => None,
        }
        .unwrap_or_else(|| format!("<what the {role} does>"));
        json!({ "role": role, "from": at(from), "to": at(to), "purpose": purpose })
    };
    if saved.is_empty() {
        return (
            IDEA_SPINE.iter().map(|role| drafted(role)).collect(),
            Vec::new(),
        );
    }
    let rank_of = |role: &Value| {
        role.as_str()
            .and_then(|r| IDEA_SPINE.iter().position(|i| *i == r))
    };
    // Each beat with the saved index it came from (None for a drafted one).
    let mut spine: Vec<(Value, Option<usize>)> = saved
        .iter()
        .cloned()
        .enumerate()
        .map(|(i, b)| (b, Some(i)))
        .collect();
    for role in STORY_ROLES {
        let beats: Vec<Value> = spine.iter().map(|(b, _)| b.clone()).collect();
        if has_purpose(&beats, role) {
            continue;
        }
        let rank = IDEA_SPINE.iter().position(|r| *r == role).unwrap_or(0);
        let before = spine
            .iter()
            .rposition(|(beat, _)| rank_of(&beat["role"]).is_some_and(|r| r < rank));
        spine.insert(before.map_or(0, |b| b + 1), (drafted(role), None));
    }
    let mut moved = vec![0; saved.len()];
    for (at, (_, from)) in spine.iter().enumerate() {
        if let Some(from) = from {
            moved[*from] = at;
        }
    }
    (spine.into_iter().map(|(b, _)| b).collect(), moved)
}

/// A who that is the viewer, never on camera in found footage.
pub(crate) fn viewer_who(who: &str) -> bool {
    static VIEWER: std::sync::LazyLock<regex_lite::Regex> = std::sync::LazyLock::new(|| {
        regex_lite::Regex::new(r"(?i)\b(you|viewers?|audience|watchers?|fans?)\b").unwrap()
    });
    VIEWER.is_match(who)
}

/// An edit of a subject in footage with no product (the original's isSubjectEdit): the brief's
/// words ask for an edit of existing material and name no product, or the video has footage and
/// the words name no product's things.
pub(crate) fn is_subject_edit(state: &AgentState, doc: &Document) -> bool {
    use regex_lite::Regex;
    use std::sync::LazyLock;
    const FORM: &str = "edits?|montages?|compilations?|highlights?|tributes?|recaps?|supercuts?|mashups?|fan ?cams?";
    static NAMES_PRODUCT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(apps?|products?|startups?|saas|software|websites?|demo|promo|commercial|screenshots?|screen recordings?)\b").unwrap()
    });
    static PRODUCT_WORDS: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(apps?|products?|launch(?:es|ing)?|features?|startups?|saas|software|websites?|brand|stores?|shop|platform|tool|service|demo|promo|ad|commercial|screenshots?|screen recordings?)\b").unwrap()
    });
    static FORM_WORD: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"(?i)\b({FORM})\b")).unwrap());
    static SUBJECT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(anime|manga|cartoons?|movies?|films?|sports?|football|soccer|basketball|baseball|hockey|tennis|boxing|mma|wrestling|racing|skat(?:e|ing)|surf(?:ing)?|travel|vacation|gameplay)\b").unwrap()
    });
    static GAME: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(&format!(r"(?i)\b(games?|gaming)\s+({FORM})\b")).unwrap());
    static ALONE: LazyLock<Regex> =
        LazyLock::new(|| Regex::new(r"(?i)\b(amvs?|scene ?packs?)\b").unwrap());
    let brief = crate::brief::load_brief(state);
    let mut parts: Vec<String> = Vec::new();
    for name in ["message", "made_from", "about"] {
        if let Some(line) = brief.fields.get(name) {
            parts.push(line.text.clone());
            parts.extend(line.quote.clone());
        }
    }
    parts.extend(brief.asks.iter().map(|ask| ask.text.clone()));
    let words = parts.join(" ");
    if words.trim().is_empty() || NAMES_PRODUCT.is_match(&words) {
        return false;
    }
    if ALONE.is_match(&words)
        || GAME.is_match(&words)
        || (FORM_WORD.is_match(&words) && SUBJECT.is_match(&words))
    {
        return true;
    }
    let footage = doc
        .scenes
        .iter()
        .flat_map(|scene| scene.layers.iter())
        .any(|layer| layer.layer_type == LayerType::Video);
    footage && !PRODUCT_WORDS.is_match(&words)
}

/// What the order reads from the project's files, each only when the step that needs it is next:
/// the picture a words-only signature starts from, and the measured song the drafted spine puts
/// its payoff on. A closure gives the picture only (tests and callers without files).
pub(crate) trait ProjectReads: Sync {
    fn picture(&self) -> Option<String>;
    fn song(&self, _state: &AgentState) -> Option<crate::audio_measure::SongFacts> {
        None
    }
    /// Whether kino could film the app this video is about (film_first.rs).
    fn can_film(&self, _stills_do: bool) -> bool {
        false
    }
    fn has_speech(
        &self,
        _doc: &Document,
        _brief: Option<&Value>,
        _scene: &kino_schema::Scene,
    ) -> bool {
        false
    }
    fn house(&self, _doc: Option<&Document>) -> Vec<kino_store::HouseMemoryRecord> {
        Vec::new()
    }
}

impl<F: Fn() -> Option<String> + Sync> ProjectReads for F {
    fn picture(&self) -> Option<String> {
        self()
    }
}

/// The project's own files: its picture (product_picture) and its measured song (song_facts).
pub(crate) struct ProjectFiles<'a> {
    pub svc: &'a crate::AgentService,
    pub project_id: &'a str,
}

impl ProjectReads for ProjectFiles<'_> {
    fn picture(&self) -> Option<String> {
        product_picture(self.svc, self.project_id)
    }

    fn song(&self, state: &AgentState) -> Option<crate::audio_measure::SongFacts> {
        crate::audio_measure::song_facts(self.svc, self.project_id, state)
    }

    fn can_film(&self, stills_do: bool) -> bool {
        crate::film_first::can_film(self.svc, self.project_id, stills_do)
    }

    fn has_speech(
        &self,
        doc: &Document,
        brief: Option<&Value>,
        scene: &kino_schema::Scene,
    ) -> bool {
        crate::needs::has_speech(self.svc, doc, brief, scene)
    }

    fn house(&self, doc: Option<&Document>) -> Vec<kino_store::HouseMemoryRecord> {
        self.svc
            .house()
            .others(self.project_id, doc.map(|d| d.name.as_str()))
    }
}

pub(crate) type Picture<'a> = &'a dyn ProjectReads;

/// No files to read: no picture and no measured song.
#[cfg(test)]
pub(crate) struct NoFiles;

#[cfg(test)]
impl ProjectReads for NoFiles {
    fn picture(&self) -> Option<String> {
        None
    }
}

/// A signature's source names the picture in this many characters at most: the style spec's
/// short limit (80) less ", <the moment>" and 30 for the agent's words.
const SOURCE_ROOM: usize = 36;

static LOGO_NAME: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)logo|icon|\b(word)?mark\b").unwrap());
static FILE_EXT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\.[a-z0-9]{1,5}$").unwrap());

/// The project's own picture for a signature: its largest
/// image (not an SVG, a logo or an icon), else its longest clip, by the library's name.
pub(crate) fn product_picture(svc: &crate::AgentService, project_id: &str) -> Option<String> {
    let media = svc.media().read_all_records().ok()?;
    let named: Vec<(&str, &str, &kino_store::MediaRecord)> = media
        .iter()
        .filter(|record| kino_store::media_allowed_in(record, project_id))
        .filter_map(|record| {
            Some((
                record.name.as_deref()?,
                record.mime.as_deref().unwrap_or(""),
                record,
            ))
        })
        .collect();
    let number = |record: &kino_store::MediaRecord, key: &str| {
        record.extra.get(key).and_then(Value::as_f64).unwrap_or(0.0)
    };
    let size = |record| number(record, "width") * number(record, "height");
    // The first of the largest, as a stable sort keeps it.
    let largest = |list: Vec<(&str, f64)>| {
        list.into_iter()
            .fold(
                None,
                |best: Option<(&str, f64)>, (name, value)| match best {
                    Some((_, most)) if most >= value => best,
                    _ => Some((name, value)),
                },
            )
            .map(|(name, _)| name.to_string())
    };
    let images = named
        .iter()
        .filter(|(name, mime, _)| {
            mime.starts_with("image/") && !mime.contains("svg") && !LOGO_NAME.is_match(name)
        })
        .map(|(name, _, record)| (*name, size(record)))
        .collect();
    let clips = named
        .iter()
        .filter(|(_, mime, _)| mime.starts_with("video/"))
        .map(|(name, _, record)| (*name, number(record, "duration")))
        .collect();
    largest(images).or_else(|| largest(clips))
}

/// A file name in the signature's source room (shortName): whitespace collapsed, and a long
/// name cut at a word, keeping its extension.
fn short_name(name: &str) -> String {
    let text = name.split_whitespace().collect::<Vec<_>>().join(" ");
    if text.chars().count() <= SOURCE_ROOM {
        return text;
    }
    let ext = FILE_EXT.find(&text).map_or("", |found| found.as_str());
    let room = SOURCE_ROOM - 3 - ext.chars().count();
    let cut: String = text.chars().take(room).collect();
    let at = cut
        .char_indices()
        .filter(|(_, c)| c.is_whitespace() || matches!(c, '.' | '_' | '-'))
        .map(|(index, _)| cut[..index].chars().count())
        .next_back();
    let kept: String = match at {
        Some(at) if at * 2 > room => cut.chars().take(at).collect(),
        _ => cut,
    };
    format!("{}...{ext}", kept.trim_end())
}

/// The treatments part of the order: write 5, then the pick, then the signature and the spine
/// the pick drafts. None once all are saved.
fn treatment_part(state: &AgentState, doc: &Document, picture: Picture) -> Option<Step> {
    let brief = state.brief.as_ref()?;
    let write = brief_call(json!({ "treatments": vec![treatment_placeholder(); 5] }));
    let treatments = &brief["treatments"];
    if treatments["list"].is_null() {
        return Some(Step::new("write 5 treatments", "notes", write));
    }
    let picked = &treatments["picked"];
    if picked.is_null() {
        let left = crate::treatments::pick_left_to_agent(brief);
        let just_start = regex_lite::Regex::new(r"(?i)just start")
            .is_ok_and(|re| re.is_match(brief["noPlayback"]["reason"].as_str().unwrap_or("")));
        let step = crate::treatments::pick_step(
            state.extra.get("tries"),
            brief,
            treatments,
            left || just_start,
            &write,
        );
        return Some(match step {
            Some((words, input)) => Step::new(words, "notes", input),
            None => Step::new(
                "ask their treatment pick",
                "notes",
                brief_call(
                    json!({ "treatments": { "pick": "<A, B or C>", "quote": "<their words>" } }),
                ),
            ),
        });
    }
    let entry = crate::treatments::picked_entry(treatments)?;
    let style = &brief["style"];
    let saved_spine: Vec<Value> = style["spine"].as_array().cloned().unwrap_or_default();
    let signatures = style["signatures"].as_array().filter(|s| !s.is_empty());
    let need_signature = !truthy(&style["idea"]) || signatures.is_none();
    let missing: Vec<&str> = if truthy(&entry["tension"]) && truthy(&entry["turn"]) {
        STORY_ROLES
            .into_iter()
            .filter(|role| !has_purpose(&saved_spine, role))
            .collect()
    } else {
        Vec::new()
    };
    if !need_signature && missing.is_empty() {
        return None;
    }
    // Beats are timed over the brief's length; else the scene's, unless it is create's default.
    let scene_seconds = Some(seconds_of(doc)).filter(|s| Some(*s) != state.default_length);
    let length = brief["length"]["seconds"].as_f64().filter(|s| *s > 0.0);
    let subject = is_subject_edit(state, doc);
    // A measured song puts the drafted payoff on its drop; read only while the spine is next.
    let spine = (!missing.is_empty()).then(|| {
        let song = picture.song(state);
        let seconds = length.or(scene_seconds);
        draft_spine(&saved_spine, entry, seconds, subject, song.as_ref())
    });
    let beat_in = |index: Option<usize>| -> Option<usize> {
        if let (Some((_, moved)), Some(index)) = (&spine, index)
            && let Some(at) = moved.get(index)
        {
            return Some(*at);
        }
        let beats = spine.as_ref().map_or(&saved_spine, |(beats, _)| beats);
        beats.iter().position(|beat| beat["role"] == "signature")
    };
    let mut fields = serde_json::Map::new();
    if brief["style"].is_null() {
        fields.insert("by".into(), json!("guessed"));
    }
    if need_signature {
        let source = entry["source"].as_str();
        let (only, material) = if subject {
            (
                "only this subject and its footage",
                "the shot of the subject",
            )
        } else {
            ("only this product", "a screenshot or clip of the product")
        };
        let source = if crate::treatments::words_only(source) {
            match picture.picture() {
                Some(name) => format!("{}, <the moment>", short_name(&name)),
                None => format!("<{material}, and the moment>"),
            }
        } else {
            source.unwrap_or_default().to_string()
        };
        if !truthy(&style["idea"]) {
            fields.insert("idea".into(), entry["idea"].clone());
        }
        let beat = beat_in(None).map_or_else(|| json!("<index of its spine beat>"), |b| json!(b));
        fields.insert(
            "signatures".into(),
            json!([{ "beat": beat, "what": entry["move"], "source": source, "why": format!("<why {only}>") }]),
        );
    } else if spine.is_some()
        && let Some(saved) = signatures
    {
        let moved: Vec<Value> = saved
            .iter()
            .map(|signature| {
                let index = signature["beat"].as_u64().map(|b| b as usize);
                let mut next = signature.clone();
                next["beat"] = json!(beat_in(index).unwrap_or(0));
                next
            })
            .collect();
        if moved.iter().zip(saved).any(|(a, b)| a["beat"] != b["beat"]) {
            fields.insert("signatures".into(), json!(moved));
        }
    }
    let has_spine = spine.is_some();
    if let Some((beats, _)) = spine {
        fields.insert("spine".into(), json!(beats));
    }
    let words = if !need_signature {
        let list = match missing.as_slice() {
            [one] => (*one).to_string(),
            [rest @ .., last] => format!("{} and {last}", rest.join(", ")),
            [] => String::new(),
        };
        format!("add the spine's {list} (notes brief style.spine)")
    } else if has_spine {
        "save the signature and spine".to_string()
    } else {
        "save the signature".to_string()
    };
    Some(Step::new(
        words,
        "notes",
        brief_call(json!({ "style": Value::Object(fields) })),
    ))
}

/// The reference parts: find 2 references, then study each of the first 2 saved.
fn reference_parts(state: &AgentState) -> Vec<Step> {
    let mut open = Vec::new();
    let refs = crate::references::saved_refs(state);
    let count = refs.saved.len();
    if count < REFERENCES_WANTED {
        let left = REFERENCES_WANTED - count;
        let found = reference_searches(state, &song_title(state));
        let search = found
            .as_ref()
            .map_or("<an edit like yours>", |f| f.search.as_str());
        let words = if count > 0 {
            format!("find {left} more reference (inspire)")
        } else {
            format!("find {REFERENCES_WANTED} references (inspire)")
        };
        let mut step = Step::new(
            words,
            "library",
            json!({ "topic": "inspire", "search": search }),
        );
        step.alt = found
            .and_then(|f| f.without_song)
            .map(|words| json!({ "topic": "inspire", "search": words }));
        open.push(step);
    }
    let unstudied: Vec<&String> = refs
        .saved
        .iter()
        .filter(|id| !refs.studied.contains(id))
        .collect();
    let needed = REFERENCES_WANTED.saturating_sub(count - unstudied.len());
    let still: Vec<String> = unstudied.into_iter().take(needed).cloned().collect();
    if count == 0 {
        open.push(Step::new(
            "study a reference (look)",
            "look",
            json!({ "mode": "reference", "ref": "<a saved reference>" }),
        ));
    } else if let Some(first) = still.first() {
        let more = if still.len() > 1 {
            format!(" +{}", still.len() - 1)
        } else {
            String::new()
        };
        let mut step = Step::new(
            format!("study {first}{more} (look)"),
            "look",
            json!({ "mode": "reference", "ref": first }),
        );
        step.refs = still.clone();
        open.push(step);
    }
    open.extend(label_part(&refs));
    open
}

/// Then label what each of the first 2 studied references shows on screen (`seen`, its moments
/// each): look at the first open moment first (seen refuses a moment that was not shown).
fn label_part(refs: &crate::references::SavedRefs) -> Option<Step> {
    let wanted: Vec<&String> = refs
        .saved
        .iter()
        .filter(|id| refs.studied.contains(id))
        .take(REFERENCES_WANTED)
        .collect();
    let left: Vec<(String, Vec<f64>)> = wanted
        .iter()
        .map(|id| ((*id).clone(), crate::references::moments_left(refs, id)))
        .filter(|(_, left)| !left.is_empty())
        .collect();
    let (first, open) = left.first().map(|(id, at)| (id.clone(), at[0]))?;
    // Labels done of all, and the moments each reference has ("6 + 4 moments" when they differ).
    let counts: Vec<(usize, usize)> = wanted
        .iter()
        .filter_map(|id| {
            let of = refs.moments.get(*id).map_or(0, Vec::len);
            (of > 0).then(|| (of, of - crate::references::moments_left(refs, id).len()))
        })
        .collect();
    let total: usize = counts.iter().map(|(of, _)| of).sum();
    let done: usize = counts.iter().map(|(_, labeled)| labeled).sum();
    let sizes: BTreeSet<usize> = counts.iter().map(|(of, _)| *of).collect();
    let amount = match sizes.iter().next() {
        _ if total == 0 => String::new(),
        Some(&per) if sizes.len() == 1 => format!(
            ": labels {done} of {total}, {per} moment{} for {}",
            if per == 1 { "" } else { "s" },
            if counts.len() > 1 {
                format!("each of {} references", counts.len())
            } else {
                "the reference".to_string()
            }
        ),
        _ => format!(
            ": labels {done} of {total}, {} moments in {} references",
            counts
                .iter()
                .map(|(of, _)| of.to_string())
                .collect::<Vec<_>>()
                .join(" + "),
            counts.len()
        ),
    };
    let more = if left.len() > 1 {
        format!(" +{}", left.len() - 1)
    } else {
        String::new()
    };
    let mut step = Step::new(
        format!("label {first}{more} on screen (seen){amount}"),
        "look",
        json!({ "mode": "reference", "ref": first, "t": open }),
    );
    step.left = left;
    Some(step)
}

/// Every part of the order still open, in order. With `ask`, the person's message comes first
/// while a part is open, the message is not stored and the video is not built (status names it;
/// the build refusal does not).
#[cfg(test)]
pub(crate) fn order_steps(state: &AgentState, doc: &Document, ask: bool) -> Vec<Step> {
    order_steps_with(state, doc, ask, &NoFiles)
}

/// order_steps, with the project's picture for a words-only signature's source.
pub(crate) fn order_steps_with(
    state: &AgentState,
    doc: &Document,
    ask: bool,
    picture: Picture,
) -> Vec<Step> {
    let parts = open_parts(state, doc, picture);
    if ask && !parts.is_empty() && !ask_given(state) && !is_built(state, doc) {
        let first = Step::new(
            ASK_STEP,
            "notes",
            json!({ "action": "brief", "fields": { "ask": "<their message, pasted whole>" } }),
        );
        return std::iter::once(first).chain(parts).collect();
    }
    parts
}

/// The designed layers (not video or audio) and every animation of a document, by id.
fn built_ids(doc: &Document) -> BTreeSet<String> {
    fn walk(list: &[Animation], found: &mut BTreeSet<String>) {
        for animation in list {
            found.insert(animation.id().to_string());
            if let Animation::Composed(composed) = animation {
                walk(&composed.animations, found);
            }
        }
    }
    let mut found = BTreeSet::new();
    for layer in doc.scenes.iter().flat_map(|scene| &scene.layers) {
        if layer.layer_type == LayerType::Audio {
            continue;
        }
        if layer.layer_type != LayerType::Video {
            found.insert(layer.id.clone());
        }
        walk(&layer.animations, &mut found);
    }
    found
}

/// "first" when an edit adds a designed layer or an animation to a video that had none, "more"
/// when it had some, else None (footage and sound placed as they are are material).
pub(crate) fn builds_something(before: &Document, after: &Document) -> Option<&'static str> {
    let old = built_ids(before);
    if built_ids(after).iter().all(|id| old.contains(id)) {
        return None;
    }
    Some(if old.is_empty() { "first" } else { "more" })
}

/// Video layers that play one after another: two in a scene (not a component) whose playback
/// ranges differ.
pub(crate) fn cuts_video(doc: &Document) -> bool {
    doc.scenes.iter().any(|scene| {
        if scene.is_component {
            return false;
        }
        let ranges: Vec<_> = scene
            .layers
            .iter()
            .filter(|layer| layer.layer_type == LayerType::Video)
            .filter_map(|layer| kino_anim::playback::media_playback_range(layer, scene.duration))
            .collect();
        ranges.iter().any(|one| {
            ranges.iter().any(|other| {
                (one.start - other.start).abs() > 0.01 || (one.end - other.end).abs() > 0.01
            })
        })
    })
}

pub(crate) fn by_person(caller: &CallerContext) -> bool {
    caller.channel == "desktop" || caller.person_approved()
}

/// Whether this video has a board stop to wait for: a briefed video at least as long as the
/// board's skip length (the brief's controls, else settings), unless the controls say "go" or the
/// settings allow it.
pub(crate) fn board_stop_applies(
    state: &AgentState,
    settings: &DashboardSettings,
    document: &Document,
) -> bool {
    if !brief_saved(state) {
        return false;
    }
    let (skip_under, _, _) = crate::stops::stop_rule(state, settings, "board");
    seconds_of(document) >= skip_under.unwrap_or(0) as f64
        && !crate::stops::goes_on_alone(state, settings, "board")
}

/// The stops a video meets, in order, and the ones "stop asking"
/// switches off.
pub(crate) const STOP_KINDS: [&str; 4] = ["board", "rough", "color", "sound"];
pub(crate) const SWITCHABLE: [&str; 3] = ["rough", "color", "sound"];

/// The person's "stop asking" is on: given and not undone (stopAskingOn).
pub(crate) fn stop_asking_on(state: &AgentState) -> bool {
    state
        .stop_asking
        .as_ref()
        .is_some_and(|on| on.is_object() && on["undoneAt"].is_null())
}

/// A round passed: the person's settings allowed it, or the person
/// approved it. A storyboard round passes only while the board it froze stands; a round the
/// brief's controls let through only while they still say "go"; one allowed in the chat only
/// while "stop asking" is on; "stop asking" itself passes only rough, color and sound. This app
/// stores an answer as approved or approved_with_notes with its readAs, the original as answered.
pub(crate) fn round_passed(state: &AgentState, round: &Value) -> bool {
    let kind = round["kind"].as_str().unwrap_or("");
    if kind == "board" {
        let standing = state
            .boards
            .iter()
            .rev()
            .find(|entry| entry["stop"] == round["id"])
            .is_some_and(|entry| entry["lapsed"].is_null());
        if !standing {
            return false;
        }
    }
    let status = StopStatus::of(round);
    if status == Some(StopStatus::Allowed) {
        return match round["allowedBy"].as_str().unwrap_or("") {
            "controls" => state
                .brief
                .as_ref()
                .is_some_and(|brief| brief["controls"]["stops"][kind] == "go"),
            "same-work" => state
                .stops
                .iter()
                .find(|entry| entry["id"] == round["covers"] && entry["id"] != round["id"])
                .is_some_and(|covered| round_passed(state, covered)),
            by => by != "chat" || stop_asking_on(state),
        };
    }
    // Nobody could answer: the work goes on, and every answer says no person saw it.
    if status == Some(StopStatus::NoPerson) {
        return true;
    }
    let read = crate::stops::read_of(round);
    let read = match status {
        Some(StopStatus::Answered) => read,
        Some(StopStatus::Approved | StopStatus::ApprovedWithNotes) => {
            Some(read.unwrap_or("approve"))
        }
        _ => None,
    };
    match read {
        Some("approve" | "approve with notes") => true,
        Some("stop asking") => SWITCHABLE.contains(&kind),
        _ => false,
    }
}

/// Computes open checkpoint stops blocking a final render: each kind this
/// video meets (as long as its skip length or longer) whose latest round did not pass, or that was
/// never asked; a switchable kind never asked passes once the person gave REPLY_LIMIT replies.
/// A kind the settings or the brief's controls allow, or a switchable one "stop asking" switched
/// off, does not wait. No brief, no stops. Each open stop with its latest round, in order.
pub(crate) fn open_stops<'a>(
    state: &'a AgentState,
    settings: &DashboardSettings,
    document: &Document,
) -> Vec<(&'static str, Option<&'a Value>)> {
    if !brief_saved(state) {
        return Vec::new();
    }
    let seconds = seconds_of(document);
    let replies = crate::brief_save::reply_count(state).0;
    let asking_off = stop_asking_on(state);
    STOP_KINDS
        .into_iter()
        .filter_map(|kind| {
            let (skip_under, _, _) = crate::stops::stop_rule(state, settings, kind);
            if seconds < skip_under.unwrap_or(0) as f64 {
                return None;
            }
            let switchable = SWITCHABLE.contains(&kind);
            let round = state.stops.iter().rev().find(|round| round["kind"] == kind);
            let passed = match round {
                Some(round) => round_passed(state, round),
                None => switchable && replies >= crate::brief::REPLY_LIMIT,
            };
            let released =
                crate::stops::goes_on_alone(state, settings, kind) || (switchable && asking_off);
            (!passed && !released).then_some((kind, round))
        })
        .collect()
}

/// How an open stop stands: "rough (C3 waiting)", "board (C1
/// changed since approved)", or just "color" when it was never asked.
pub(crate) fn open_words(kind: &str, round: Option<&Value>) -> String {
    let Some(round) = round else {
        return kind.to_string();
    };
    let words = match StopStatus::of(round) {
        Some(StopStatus::Rejected) => "redo",
        Some(StopStatus::Answered) if crate::stops::read_of(round) == Some("redo") => "redo",
        Some(StopStatus::Allowed) => "asking again",
        Some(own @ (StopStatus::Waiting | StopStatus::Lapsed | StopStatus::Reopened)) => {
            own.as_str()
        }
        _ if kind == "board" => "changed since approved",
        Some(other) => other.as_str(),
        None => round["status"].as_str().unwrap_or(""),
    };
    format!("{kind} ({} {words})", round["id"].as_str().unwrap_or(""))
}

/// Refuses a final render while checkpoint stops remain open (`stops_open`): board, rough,
/// color, and sound stops that were never asked, are waiting, are in redo,
/// or an approval that lapsed (`stops_open`). Drafts never wait. The person's own render is told
/// to answer them; an agent asks them in order, or ends its turn while one waits.
pub(crate) fn refuse_final_while_stops_open(
    state: &AgentState,
    settings: &DashboardSettings,
    caller: &CallerContext,
    document: &Document,
) -> Option<ToolResponse> {
    let open = open_stops(state, settings, document);
    let (first_kind, first_round) = *open.first()?;
    let listed: Vec<String> = open
        .iter()
        .map(|(kind, round)| open_words(kind, *round))
        .collect();
    let listed = listed.join(", ");
    let waiting = open
        .iter()
        .find_map(|(_, round)| round.filter(|round| crate::stops::is_waiting(round)));
    let next = match waiting {
        _ if by_person(caller) => {
            "Answer them when your agent asks, or set them to allow in settings \u{203a} stops."
                .to_string()
        }
        Some(round) => format!(
            "{id} waits for the person in kino: notes {{action:\"wait\", id:\"{id}\"}}.",
            id = round["id"].as_str().unwrap_or("")
        ),
        None => format!("Ask them in order: notes {{action:\"checkpoint\", id:\"{first_kind}\"}}."),
    };
    // The next call follows the first open stop: wait for the person's answer in kino, else ask it.
    let call = match first_round.filter(|round| crate::stops::is_waiting(round)) {
        Some(round) => Step::new(
            "wait for their answer in kino",
            "notes",
            json!({ "action": "wait", "id": round["id"] }),
        ),
        None => Step::new(
            format!("ask {first_kind}"),
            "notes",
            json!({ "action": "checkpoint", "id": first_kind }),
        ),
    };
    let draft_note = if open.iter().any(|(kind, _)| *kind == "board") {
        "Save and approve the storyboard first; look shows frames now."
    } else {
        "A draft render works now."
    };
    let mut response = refusal(
        "stops_open",
        format!("A final render waits for this video's stops: {listed}. {draft_note}"),
        next,
        &call,
    );
    let stops: Vec<Value> = open
        .iter()
        .map(|(kind, round)| match round {
            Some(round) => json!({ "kind": kind, "id": round["id"], "status": round["status"] }),
            None => json!({ "kind": kind }),
        })
        .collect();
    response.data["stops"] = json!(stops);
    Some(response)
}

/// Whether a briefed non-minimal video's plan has been cleared to execute (either the person
/// approved the plan directly or a storyboard round passed).
pub(crate) fn plan_approved(state: &AgentState) -> bool {
    if state
        .plan
        .approved_at
        .as_deref()
        .is_some_and(|s| !s.trim().is_empty())
    {
        return true;
    }
    crate::stops::parse_stops(state)
        .iter()
        .any(|round| round.kind == crate::stops::StopKind::Board && round.status.is_passing())
}

/// Gate preventing an agent from ticking off plan steps before the person approves the draft
/// plan (or passes the storyboard stop) on a briefed non-minimal video that qualifies for stops.
pub(crate) fn plan_gate(
    state: &AgentState,
    settings: &DashboardSettings,
    caller: &CallerContext,
    document: &Document,
) -> Option<Step> {
    if by_person(caller) || !board_stop_applies(state, settings, document) || plan_approved(state) {
        return None;
    }
    Some(if document.board.is_some() {
        Step::new(
            "ask board to approve the draft plan",
            "notes",
            json!({ "action": "checkpoint", "id": "board" }),
        )
    } else {
        Step::new(
            "save the storyboard and ask for approval",
            "edit",
            json!({ "ops": [{ "op": "board", "music": "<song layer or file>", "shots": [{ "<library {topic:\"op\", name:\"board\"}>": "" }] }] }),
        )
    })
}

/// The board stop as the board gate reads it: open on a briefed video at least as long as the
/// board's skip length (the brief's controls, else settings), unless the controls say "go" or
/// the settings allow it; held until a board round was approved once. `document` is the video
/// the stop is judged on; `saved` whether the board counts as saved. Some(step) while it holds.
pub(crate) fn board_gate(
    state: &AgentState,
    settings: &DashboardSettings,
    caller: &CallerContext,
    document: &Document,
    saved: bool,
) -> Option<Step> {
    if by_person(caller) || !board_stop_applies(state, settings, document) {
        return None;
    }
    let passed_once = crate::stops::parse_stops(state)
        .iter()
        .any(|round| round.kind == crate::stops::StopKind::Board && round.status.is_passing());
    if passed_once {
        return None;
    }
    Some(if saved {
        Step::new(
            "ask board",
            "notes",
            json!({ "action": "checkpoint", "id": "board" }),
        )
    } else {
        Step::new(
            "save the storyboard",
            "edit",
            json!({ "ops": [{ "op": "board", "music": "<song layer or file>", "shots": [{ "<library {topic:\"op\", name:\"board\"}>": "" }] }] }),
        )
    })
}

fn refusal(code: &str, message: String, detail: String, call: &Step) -> ToolResponse {
    let text = if detail.is_empty() {
        message
    } else {
        format!("{message} {detail}")
    };
    let mut response =
        ToolResponse::error(code, text).with_next(crate::brief_save::call_text(&call.next_call()));
    response.data["nextCall"] = call.next_call();
    response
}

/// Building before the order is done: `order_needed`, naming every open part with its call.
pub(crate) fn refuse_out_of_order(
    state: &AgentState,
    caller: &CallerContext,
    document: &Document,
    picture: Picture,
) -> Option<ToolResponse> {
    if by_person(caller) || !brief_saved(state) || is_minimal_brief(state) {
        return None;
    }
    let steps = order_steps_with(state, document, false, picture);
    let (order, later) = steps.split_first()?;
    let skip = if order.tool == "notes" {
        "edit waive_check {code:\"treatments\", target:\"*\", reason}"
    } else {
        "edit waive_check {code:\"reference\", target:\"*\", reason}"
    };
    let then = if later.is_empty() {
        String::new()
    } else {
        let words: Vec<&str> = later.iter().map(|entry| entry.step.as_str()).collect();
        format!(" Then: {}.", words.join("; "))
    };
    let also = order
        .alt
        .as_ref()
        .map(|alt| format!(" Or without the song: {}.", call_text("library", alt)))
        .unwrap_or_default();
    let study = if order.refs.is_empty() {
        String::new()
    } else {
        let calls: Vec<String> = order
            .refs
            .iter()
            .map(|r| call_text("look", &json!({ "mode": "reference", "ref": r })))
            .collect();
        format!(
            " {REFERENCES_WANTED} saved references must each be studied; still to study: {}.",
            calls.join(", ")
        )
    };
    // The label step names every moment still open, with one ready seen call.
    let label = match order.left.first() {
        Some((first, at)) => {
            let moments: Vec<String> = order
                .left
                .iter()
                .map(|(id, at)| {
                    let times: Vec<String> = at.iter().map(f64::to_string).collect();
                    format!("{id} at {}", times.join(", "))
                })
                .collect();
            format!(
                " Moments still to label: {}. Each: look {{mode:\"reference\", ref, t}} shows it, then library {{topic:\"inspire\", name:\"seen {first} @{} <kinds>: <what you see>\"}}.",
                moments.join("; "),
                at[0]
            )
        }
        None => String::new(),
    };
    Some(refusal(
        "order_needed",
        format!(
            "Nothing was built: this briefed video finds its idea before the template. Next: {}.{then}",
            order.step
        ),
        format!(
            "Send the call below, then build.{also}{study}{label} Importing media, set_brand, notes, library, look and inspect work now. A deliberate skip the person sees: {skip}."
        ),
        order,
    ))
}

/// A board op for what the refused edit was adding, ready to send: a shot from each time a new
/// picture or text comes on, with its media and words, over the music it had. The agent corrects
/// it instead of writing it from nothing.
fn board_from(before: &Document, after: &Document) -> Value {
    let none = json!({ "op": "board", "music": "none", "shots": [{ "cue": 0, "dur": 5 }] });
    let Some(scene) = after.scenes.iter().find(|s| !s.is_component) else {
        return none;
    };
    let placed: BTreeSet<&str> = before
        .scenes
        .iter()
        .flat_map(|scene| scene.layers.iter().map(|layer| layer.id.as_str()))
        .collect();
    let music = scene
        .layers
        .iter()
        .filter(|l| l.layer_type == LayerType::Audio && l.src.starts_with("/api/media/"))
        .filter_map(|l| {
            let range = kino_anim::playback::media_playback_range(l, scene.duration)?;
            Some((l, range.start, range.end))
        })
        .max_by(|a, b| (a.2 - a.1).total_cmp(&(b.2 - b.1)));
    // Sound the board itself adds plays from 0 s.
    let (from, to) = music.map_or((0.0, scene.duration), |(layer, from, to)| {
        let kept = placed.contains(layer.id.as_str());
        (if kept { from } else { 0.0 }, to)
    });
    // A layer in a hidden group is hidden too, like the words a program reads and draws itself.
    let by_id = scene.layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let shown = |l: &kino_schema::Layer| {
        l.visible && (kino_ops::ancestors_of(l, &by_id).iter()).all(|group| group.visible)
    };
    let new: Vec<_> = scene
        .layers
        .iter()
        .filter(|l| !placed.contains(l.id.as_str()) && shown(l))
        .filter(|l| {
            matches!(
                l.layer_type,
                LayerType::Video | LayerType::Image | LayerType::Text
            )
        })
        .collect();
    let tenth = |t: f64| (t * 10.0).round() / 10.0;
    let mut cuts = vec![from];
    for layer in &new {
        let steps = ((to - from) * 10.0).ceil().max(0.0) as usize;
        if let Some(on) = (0..steps)
            .map(|i| from + i as f64 / 10.0)
            .find(|t| crate::bare_gaps::visible_at(layer, *t + 0.01))
        {
            cuts.push(tenth(on));
        }
    }
    let in_time = |t: &f64| *t > from && *t < to - 0.5;
    cuts.extend(drawn_cuts(after, scene).into_iter().filter(in_time));
    cuts.sort_by(f64::total_cmp);
    cuts.dedup_by(|a, b| *a - *b < 0.5);
    cuts.truncate(24);
    let shots: Vec<Value> = (cuts.iter().enumerate())
        .map(|(i, &cue)| {
            let end = cuts.get(i + 1).copied().unwrap_or(to);
            let mid = (cue + end) / 2.0;
            let on = || new.iter().filter(|l| crate::bare_gaps::visible_at(l, mid));
            let mut shot = json!({ "cue": cue, "dur": ((end - cue) * 1000.0).round() / 1000.0 });
            let picture = on()
                .filter(|l| l.src.starts_with("/api/media/"))
                .max_by(|a, b| (a.width * a.height).total_cmp(&(b.width * b.height)));
            if let Some(picture) = picture {
                shot["media"] = json!(picture.src);
                if picture.layer_type == LayerType::Video {
                    shot["in"] = json!(tenth(picture.media_offset));
                }
            }
            let words: Vec<&str> = on()
                .filter(|l| l.layer_type == LayerType::Text)
                .flat_map(|l| read_words(&l.text))
                .collect();
            if !words.is_empty() {
                shot["text"] = json!(words[..words.len().min(BOARD_WORDS)].join(" "));
            }
            shot
        })
        .collect();
    json!({ "op": "board", "music": music.map_or("none", |(l, ..)| l.src.as_str()), "shots": shots })
}

/// Words of a shot a suggested board repeats: enough to know the text by.
const BOARD_WORDS: usize = 12;

/// The words of a text layer that a person reads: none of a list of numbers a program reads.
fn read_words(text: &str) -> Vec<&str> {
    let words: Vec<&str> = text.split_whitespace().collect();
    let is_data = |word: &&&str| {
        word.split([',', ';', ':', '|', '/'])
            .filter(|part| !part.is_empty())
            .all(|part| part.parse::<f64>().is_ok())
    };
    let data = words.iter().filter(is_data).count();
    let longest = words.iter().map(|word| word.len()).max().unwrap_or(0);
    // "2026" or "3 2 1" is something to read; a hundred values, or one endless word, is not.
    if (data > 6 && data * 2 > words.len()) || longest > 60 {
        return Vec::new();
    }
    words
}

/// Where a film drawn by programs changes shot: where each program starts, and the times of a list
/// they read that divides the scene into shots (from 0, each row 0.5 s or more after the last).
/// Empty for one drawn shot, however much happens in it.
fn drawn_cuts(doc: &Document, scene: &kino_schema::Scene) -> Vec<f64> {
    let mut cuts: Vec<f64> = (scene.layers.iter())
        .flat_map(|layer| &layer.animations)
        .filter_map(|animation| match animation {
            kino_schema::Animation::Effect(effect) if effect.effect == "program" => {
                Some(effect.start)
            }
            _ => None,
        })
        .collect();
    for list in kino_ops::lists_read(scene) {
        let rows = doc.data_rows(&scene.id, &list).unwrap_or_default();
        let times: Vec<f64> = rows.iter().filter_map(|row| row.first().copied()).collect();
        let shots = (2..=24).contains(&times.len())
            && times[0].abs() < 0.05
            && times.windows(2).all(|pair| pair[1] - pair[0] >= 0.5);
        if shots {
            cuts.extend(times);
        }
    }
    cuts
}

/// The first build or the first cut before the storyboard: `board_needed`. The saved board is
/// read from the document the edit started from, so an edit that saves the board and cuts in one
/// call is refused whole.
pub(crate) fn refuse_before_board(
    state: &AgentState,
    settings: &DashboardSettings,
    caller: &CallerContext,
    before: &Document,
    after: &Document,
) -> Option<ToolResponse> {
    if !(builds_something(before, after) == Some("first")
        || (!cuts_video(before) && cuts_video(after)))
    {
        return None;
    }
    let mut gate = board_gate(state, settings, caller, after, before.board.is_some())?;
    if before.board.is_none() {
        let mut ops = vec![board_from(before, after)];
        // The refused edit also made the scene shorter: a board that short needs it to be.
        let main = |doc: &Document| {
            let scene = doc.scenes.iter().find(|s| !s.is_component)?;
            Some((scene.id.clone(), scene.duration))
        };
        if let (Some((id, was)), Some((same, now))) = (main(before), main(after))
            && id == same
            && now < was
        {
            ops.insert(
                0,
                json!({ "op": "update_scene", "scene": id, "properties": { "duration": now } }),
            );
        }
        gate.input = json!({ "ops": ops });
    }
    let placed: BTreeSet<&str> = before
        .scenes
        .iter()
        .flat_map(|scene| scene.layers.iter().map(|layer| layer.id.as_str()))
        .collect();
    let clips = after.scenes.iter().any(|scene| {
        scene.layers.iter().any(|layer| {
            layer.layer_type == LayerType::Video && !placed.contains(layer.id.as_str())
        })
    });
    let drawn = (after.scenes.iter()).any(|scene| !drawn_cuts(after, scene).is_empty());
    let hear = if drawn && before.board.is_none() && !clips {
        " For a shot your program draws, add move {kind:\"drawn\", own:\"<what happens, made of what>\"}."
    } else if clips {
        " To see a clip with its sound before the board, no layer needed: look {mode:\"source\", layer:\"<clip code>\"}."
    } else {
        ""
    };
    Some(refusal(
        "board_needed",
        format!(
            "Nothing was built: the storyboard comes before the cut, so the person can still change it. Next: {}.",
            gate.step
        ),
        format!(
            "{}Importing media, the board op, library, look, notes and inspect work now.{hear}",
            references_first(state, after).map_or_else(String::new, |step| format!(
                "Before it, {}: {}. ",
                step.step,
                call_text(step.tool, &step.input)
            ))
        ),
        &gate,
    ))
}

/// The order gate (on the first build) and the board gate, on the edit as built.
pub(crate) fn refuse_unbuilt(
    state: &AgentState,
    settings: &DashboardSettings,
    caller: &CallerContext,
    before: &Document,
    after: &Document,
    picture: Picture,
) -> Option<ToolResponse> {
    // In auto mode the order is advice: the edit's receipt says it (`order_reminder`).
    if !settings.is_auto()
        && builds_something(before, after) == Some("first")
        && let Some(refused) = refuse_out_of_order(state, caller, after, picture)
    {
        return Some(refused);
    }
    refuse_before_board(state, settings, caller, before, after)
}

/// What auto mode says, once, on the first build instead of refusing it: the step left out.
pub(crate) fn order_reminder(
    state: &AgentState,
    settings: &DashboardSettings,
    caller: &CallerContext,
    before: &Document,
    after: &Document,
    picture: Picture,
) -> Option<String> {
    if !settings.is_auto() || builds_something(before, after) != Some("first") {
        return None;
    }
    let refused = refuse_out_of_order(state, caller, after, picture)?;
    let next = refused.next.unwrap_or_default();
    Some(format!(
        "auto mode: built before its idea was found; the video is better with it: {next}"
    ))
}

/// A draft render waits for the storyboard too, for the agent's calls only.
pub(crate) fn refuse_draft_before_board(
    state: &AgentState,
    settings: &DashboardSettings,
    caller: &CallerContext,
    document: &Document,
) -> Option<ToolResponse> {
    let gate = board_gate(state, settings, caller, document, document.board.is_some())?;
    Some(refusal(
        "board_needed",
        format!(
            "A draft waits for the storyboard (never asked): ask board first; look shows frames now. Next: {}.",
            gate.step
        ),
        "Importing media, the board op, library, look, notes and inspect work now.".to_string(),
        &gate,
    ))
}

#[cfg(test)]
mod call_tests;

#[cfg(test)]
mod tests {
    use super::*;

    fn briefed(seconds: f64) -> (AgentState, Document) {
        let state = AgentState {
            brief: Some(
                json!({ "rev": 1, "fields": { "message": { "text": "A \"Night Bus\" and 'Kai' story", "by": "you" } } }),
            ),
            ..AgentState::default()
        };
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = seconds;
        doc.scenes[0].layers.clear();
        (state, doc)
    }

    #[test]
    fn a_drawn_film_is_one_shot_until_its_programs_or_lists_divide_it() {
        let (_, before) = briefed(20.0);
        let mut after = before.clone();
        let program = |start: f64, code: &str| {
            serde_json::from_value(json!({ "id": format!("p{start}"), "name": "drawn", "kind": "effect", "easing": "linear", "effect": "program", "start": start, "duration": 20.0 - start, "code": code }))
                .expect("an effect")
        };
        let mut film = kino_schema::create_layer_with_id(kino_schema::LayerType::Rectangle, "film");
        film.animations = vec![program(
            0.0,
            "fn paint(uv: vec2f) -> vec4f { return layer(uv); }",
        )];
        // The words the program reads sit in a hidden group: nobody sees them as text.
        let mut group = kino_schema::create_layer_with_id(kino_schema::LayerType::Group, "input");
        group.visible = false;
        let mut word = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, "word");
        word.parent_id = Some("input".to_string());
        word.text = "R".to_string();
        after.scenes[0].layers = vec![film, group, word];
        let shots = |doc: &Document| {
            board_from(&before, doc)["shots"]
                .as_array()
                .unwrap()
                .clone()
        };
        let one = shots(&after);
        assert_eq!(one.len(), 1, "{one:?}");
        assert!(!json!(one).to_string().contains("\"R\""), "{one:?}");

        after.scenes[0].layers[0].animations.push(program(
            8.0,
            "fn paint(uv: vec2f) -> vec4f { return layer(uv); }",
        ));
        assert_eq!(shots(&after).len(), 2);

        // A visible layer that holds a program's numbers is not text; long words are cut short.
        let mut numbers = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, "values");
        numbers.text = (0..170).map(|i| format!("0.{i} ")).collect();
        let mut line = kino_schema::create_layer_with_id(kino_schema::LayerType::Text, "line");
        line.text = format!("The 3 of us {}", "went on ".repeat(40));
        after.scenes[0].layers.extend([numbers, line]);
        let long = shots(&after);
        assert_eq!(
            long[0]["text"],
            "The 3 of us went on went on went on went on"
        );
    }

    #[test]
    fn quoted_names_fill_the_first_search_and_skip_apostrophes() {
        assert_eq!(
            quoted("it's \"Neon Rain\" (‘Kai’) and 'x' 'Sora'."),
            vec!["Neon Rain", "Kai", "Sora"]
        );
        let (mut state, _) = briefed(10.0);
        let found = reference_searches(&state, &song_title(&state)).unwrap();
        assert_eq!(found.search, "Night Bus Kai edit");
        assert_eq!(found.without_song, None);
        // The song the person named joins the search (its noise words and brackets off), and the
        // find step offers the same search without it.
        state.extra.insert(
            "soundtrack".into(),
            json!({ "candidates": [{ "id": "s1", "picked": true, "named": "Kai Theme (Official Audio)" }] }),
        );
        let found = reference_searches(&state, &song_title(&state)).unwrap();
        assert_eq!(found.search, "Night Bus Kai Theme edit");
        assert_eq!(found.without_song.as_deref(), Some("Night Bus edit"));
        let (_, doc) = briefed(10.0);
        let find = &order_steps(&state, &doc, false)[0];
        assert_eq!(
            find.alt,
            Some(json!({ "topic": "inspire", "search": "Night Bus edit" }))
        );
    }

    #[test]
    fn one_search_is_compared_before_a_save_by_a_second_search_or_3_reads() {
        let (mut state, doc) = briefed(10.0);
        state.extra.insert(
            "refSearches".into(),
            json!([{ "n": 1, "query": "Night Bus Kai edit", "kind": "videos", "ids": ["yt:a", "yt:b", "yt:c", "yt:d"] }]),
        );
        state.extra.insert("read".into(), json!(["yt:a"]));
        let (compare, ids) = compare_step(&state, &doc).unwrap();
        assert_eq!(compare.step, "compare: search again (1 of 3 read)");
        assert_eq!(ids.len(), 4);
        assert_eq!(
            compare.input["search"],
            "<Night Bus plus other words: the song, the kind of edit, or where its makers post>"
        );
        assert_eq!(
            order_steps(&state, &doc, false)[0].step,
            "compare: search again (1 of 3 read)"
        );
        let (message, call) = compare_refusal(&state, &doc, "yt:b").unwrap();
        assert!(message.ends_with("first: nothing was compared yet (1 of 3 results read, and no second search with results of its own). Search again with other words, or read 3 of the results (library {topic:\"inspire\", name:\"yt:b\"}, library {topic:\"inspire\", name:\"yt:c\"}); or choose the 2 that fit this edit and save both in one call: name:\"save yt:b yt:<id>\"."), "{message}");
        assert_eq!(call["tool"], "library");
        // After the brief the next step is the references, before the first build: a search, then
        // one call that saves two of what it found. Once something is built it is too late.
        let first = references_first(&state, &doc).unwrap();
        assert_eq!(first.input["name"], "save yt:a yt:b");
        assert!(
            first.step.contains("before the first build"),
            "{}",
            first.step
        );
        let (mut fresh, _) = briefed(10.0);
        let search = references_first(&fresh, &doc).unwrap();
        assert_eq!(search.input["topic"], "inspire");
        assert!(search.input["search"].is_string());
        fresh
            .extra
            .insert("firstBuild".into(), json!({ "saved": [] }));
        assert!(references_first(&fresh, &doc).is_none());
        // A second search that found something new, or 3 reads, ends it.
        let mut later = state.clone();
        later
            .extra
            .get_mut("refSearches")
            .unwrap()
            .as_array_mut()
            .unwrap()
            .push(json!({ "n": 2, "query": "kai amv", "kind": "videos", "ids": ["yt:z"] }));
        assert!(compare_step(&later, &doc).is_none());
        state
            .extra
            .insert("read".into(), json!(["yt:a", "yt:b", "yt:c"]));
        assert!(compare_step(&state, &doc).is_none());
        assert!(compare_refusal(&state, &doc, "yt:b").is_none());
    }

    #[test]
    fn the_order_asks_for_references_then_their_study_and_names_the_message_first() {
        let (mut state, doc) = briefed(10.0);
        let steps = order_steps(&state, &doc, true);
        let words: Vec<&str> = steps.iter().map(|s| s.step.as_str()).collect();
        assert_eq!(
            words,
            vec![
                "save their message (ask)",
                "find 2 references (inspire)",
                "study a reference (look)",
                "write 5 treatments"
            ]
        );
        state.extra.insert(
            "references".into(),
            json!({ "saved": ["r1", "r2"], "studied": ["r2"] }),
        );
        let steps = order_steps(&state, &doc, false);
        assert_eq!(steps.len(), 2);
        assert_eq!(steps[0].step, "study r1 (look)");
        assert_eq!(steps[0].refs, vec!["r1"]);
        // A studied reference's moments are labeled next, the first open one looked at first.
        state.extra.insert(
            "references".into(),
            json!({ "saved": ["r1", "r2"], "studied": ["r2"], "moments": { "r2": [1.0, 3.0, 5.0] },
                "seen": { "r2": [{ "at": 1.0, "kinds": ["type"], "words": "big caps" }] } }),
        );
        let steps = order_steps(&state, &doc, false);
        assert_eq!(
            steps[1].step,
            "label r2 on screen (seen): labels 1 of 3, 3 moments for the reference"
        );
        assert_eq!(
            steps[1].input,
            json!({ "mode": "reference", "ref": "r2", "t": 3.0 })
        );
        assert_eq!(steps[1].left, vec![("r2".to_string(), vec![3.0, 5.0])]);
        // Under 5 s, or without a saved brief, nothing is ordered.
        let (short_state, short) = briefed(4.0);
        assert!(order_steps(&short_state, &short, true).is_empty());
        state.brief = Some(json!({ "fields": {} }));
        assert!(order_steps(&state, &doc, true).is_empty());
    }

    #[test]
    fn treatments_then_their_pick_then_the_signature_and_spine_it_drafts() {
        let (mut state, mut doc) = briefed(10.0);
        doc.check_waivers = Some(vec![kino_schema::CheckWaiver {
            code: "reference".into(),
            target: "*".into(),
            reason: "test".into(),
            detail: None,
            extra: Default::default(),
        }]);
        let first = order_steps(&state, &doc, false);
        assert_eq!(first[0].step, "write 5 treatments");
        let list = first[0].input["fields"]["treatments"].clone();
        assert_eq!(list.as_array().map(Vec::len), Some(5));
        assert_eq!(
            list[0]["who"],
            "<whose want or fear drives it: a person, a crew, a viewer, a thing; 40 characters at most>"
        );
        let entry = |idea: &str, who: &str, p: f64| json!({ "idea": idea, "who": who, "tension": "will it rain?", "turn": "the bus stops", "move": "whip-pan", "ending": "the last stop", "type": format!("{who} serif"), "p": p, "source": "bus.mp4" });
        let five = json!([
            entry("a", "Kai", 0.2),
            entry("b", "the bus", 0.4),
            entry("c", "a dog", 0.9),
            entry("d", "the city", 0.1),
            entry("e", "rain", 0.3)
        ]);
        let brief = state.brief.as_mut().unwrap();
        crate::brief::save_treatments(brief, &json!({ "treatments": five }), None).unwrap();
        assert_eq!(brief["rev"], 2);
        assert_eq!(
            order_steps(&state, &doc, false)[0].step,
            "ask their treatment pick"
        );
        // A pick left to the agent ("your call") is its own, with why.
        let brief = state.brief.as_mut().unwrap();
        brief["log"] = json!([{ "q": crate::treatments::PICK_QUESTION, "a": "your call" }]);
        assert_eq!(
            order_steps(&state, &doc, false)[0].step,
            "pick a treatment, with why"
        );
        let pick = json!({ "treatments": { "pick": "A", "why": "everyone rode that bus" } });
        crate::brief::save_treatments(state.brief.as_mut().unwrap(), &pick, None).unwrap();
        let brief = state.brief.as_ref().unwrap();
        assert_eq!(brief["fields"]["idea"]["text"], "d");
        assert_eq!(brief["style"]["type"], "the city serif");
        let step = &order_steps(&state, &doc, false)[0];
        assert_eq!(step.step, "save the signature and spine");
        let style = &step.input["fields"]["style"];
        assert_eq!(style["signatures"][0]["beat"], 3);
        assert_eq!(
            style["spine"][1],
            json!({ "role": "problem", "from": 1, "to": 3, "purpose": "will it rain?" })
        );
        // A words-only source starts from the project's picture, a long name cut at a word.
        let mut words = state.clone();
        let list = &mut words.brief.as_mut().unwrap()["treatments"]["list"];
        for entry in list.as_array_mut().unwrap() {
            entry["source"] = json!("the tagline");
        }
        let picture = || Some("Kino   launch screenshot final version 2.png".to_string());
        let step = &order_steps_with(&words, &doc, false, &picture)[0];
        assert_eq!(
            step.input["fields"]["style"]["signatures"][0]["source"],
            "Kino launch screenshot final....png, <the moment>"
        );
        let step = &order_steps(&words, &doc, false)[0];
        assert_eq!(
            step.input["fields"]["style"]["signatures"][0]["source"],
            "<a screenshot or clip of the product, and the moment>"
        );
        // A measured song puts the payoff where fit_music puts its drop (songPayoff over the
        // same 10 s: 4.5 s), and the beats before it scale to fit.
        struct Song;
        impl ProjectReads for Song {
            fn picture(&self) -> Option<String> {
                None
            }
            fn song(&self, _: &AgentState) -> Option<crate::audio_measure::SongFacts> {
                let part = |kind: &str, at: f64, weight: f64| kino_audio_plan::beats::SongSection {
                    kind: kind.into(),
                    at,
                    weight: Some(weight),
                    bar: None,
                };
                Some(crate::audio_measure::SongFacts {
                    sections: vec![
                        part("intro", 0.0, 0.5),
                        part("build", 8.0, 0.5),
                        part("drop", 16.0, 1.0),
                        part("outro", 32.0, 0.5),
                    ],
                    seconds: 40.0,
                    whole: true,
                    grid: kino_audio_plan::beats::BarGrid {
                        bar: 2.0,
                        beat: 0.5,
                        downbeat: 0.0,
                    },
                })
            }
        }
        let on_drop = &order_steps_with(&state, &doc, false, &Song)[0];
        let times: Vec<(Value, Value)> = on_drop.input["fields"]["style"]["spine"]
            .as_array()
            .unwrap()
            .iter()
            .map(|beat| (beat["from"].clone(), beat["to"].clone()))
            .collect();
        assert_eq!(
            json!(times),
            json!([
                [0, 0.6],
                [0.6, 1.9],
                [1.9, 2.9],
                [2.9, 4.5],
                [4.5, 9],
                [9, 10]
            ])
        );
        let saved = &mut state.brief.as_mut().unwrap()["style"];
        saved["signatures"] = style["signatures"].clone();
        saved["spine"] = style["spine"].clone();
        assert!(order_steps(&state, &doc, false).is_empty());
    }

    #[test]
    fn a_build_is_first_more_or_nothing_and_a_cut_needs_two_ranges() {
        let (_, before) = briefed(10.0);
        let mut after = before.clone();
        let clip = kino_schema::create_layer_with_id(LayerType::Video, "v1");
        after.scenes[0].layers.push(clip.clone());
        assert_eq!(builds_something(&before, &after), None);
        assert!(!cuts_video(&after));
        let mut second = kino_schema::create_layer_with_id(LayerType::Video, "v2");
        second.media_start = 4.0;
        after.scenes[0].layers.push(second);
        assert!(cuts_video(&after));
        let title = kino_schema::create_layer_with_id(LayerType::Text, "t1");
        after.scenes[0].layers.push(title);
        assert_eq!(builds_something(&before, &after), Some("first"));
        assert_eq!(builds_something(&after, &after), None);
    }

    #[test]
    fn the_board_gate_holds_until_a_board_round_passes_and_skips_short_videos() {
        let (mut state, doc) = briefed(10.0);
        let settings = DashboardSettings::default();
        let caller = CallerContext::default();
        let gate = board_gate(&state, &settings, &caller, &doc, false).unwrap();
        assert_eq!(gate.step, "save the storyboard");
        let gate = board_gate(&state, &settings, &caller, &doc, true).unwrap();
        assert_eq!(
            call_text(gate.tool, &gate.input),
            "notes {\"action\":\"checkpoint\",\"id\":\"board\"}"
        );
        // That call asks with the saved board: a waiting round holds the gate and the final render
        // until the person passes it.
        let mut boarded = doc.clone();
        boarded.board = Some(
            serde_json::from_value(json!({ "rev": 1, "music": "none", "shots": [{
                "id": "S1", "cue": 0, "dur": 10, "pacing": "beat_cut", "media": "clip.mp4", "in": 0,
                "crop": "whole", "subject": "none", "follow": "steady", "text": "none",
                "sound": "none", "why": "the hook",
                "move": { "kind": "camera", "name": "frame", "ref": "agent-launch@11.25" } }] }))
            .unwrap(),
        );
        let mut asked = state.clone();
        let given = crate::board_ask::Given {
            all: false,
            fresh: None,
            words: &Value::Null,
            sound_files: false,
            client: None,
            waived: "",
            heard: "",
            names: &Default::default(),
            footage: &[],
            style_frame: None,
        };
        let step =
            crate::board_ask::checkpoint_step(&mut asked, &settings, &boarded, 2, "w", &given);
        let step = step.map_err(|refused| refused.message).expect("asked");
        assert_eq!(step.data["status"], "waiting_for_you");
        assert!(board_gate(&asked, &settings, &caller, &boarded, true).is_some());
        assert_eq!(
            refuse_final_while_stops_open(&asked, &settings, &caller, &boarded)
                .map(|r| (r.text, r.next)),
            Some((
                "A final render waits for this video's stops: board (C1 waiting). Save and approve the storyboard first; look shows frames now. C1 waits for the person in kino: notes {action:\"wait\", id:\"C1\"}.".to_string(),
                Some(r#"notes {"action":"wait","id":"C1"}"#.to_string())
            ))
        );
        let (_, short) = briefed(7.0);
        assert!(board_gate(&state, &settings, &caller, &short, false).is_none());
        let person = CallerContext {
            channel: "desktop".into(),
            ..CallerContext::default()
        };
        assert!(board_gate(&state, &settings, &person, &doc, false).is_none());
        let final_words = |state: &AgentState| {
            refuse_final_while_stops_open(state, &settings, &caller, &doc).map(|r| r.text)
        };
        assert_eq!(
            final_words(&state).as_deref(),
            Some(
                "A final render waits for this video's stops: board. Save and approve the storyboard first; look shows frames now. Ask them in order: notes {action:\"checkpoint\", id:\"board\"}."
            )
        );
        state.stops.push(json!({ "id": "C1", "kind": "board", "status": "approved", "question": "", "askedAt": "", "rev": 1 }));
        assert!(board_gate(&state, &settings, &caller, &doc, false).is_none());
        // The approval stands while its frozen board does; once the board's changes lapse it,
        // the board gate still lets the cut go on and the final render waits.
        state.boards.push(json!({ "stop": "C1" }));
        assert_eq!(final_words(&state), None);
        state.boards[0]["lapsed"] = json!({ "rev": 4 });
        let refused = refuse_final_while_stops_open(&state, &settings, &caller, &doc).unwrap();
        assert_eq!(
            (refused.text.as_str(), refused.next.as_deref()),
            (
                "A final render waits for this video's stops: board (C1 changed since approved). Save and approve the storyboard first; look shows frames now. Ask them in order: notes {action:\"checkpoint\", id:\"board\"}.",
                Some(r#"notes {"action":"checkpoint","id":"board"}"#)
            )
        );
        assert_eq!(refused.error_code.as_deref(), Some("stops_open"));
        assert!(board_gate(&state, &settings, &caller, &doc, false).is_none());
        assert!(refuse_final_while_stops_open(&state, &settings, &caller, &short).is_none());

        // A video of 15 s or more also waits for rough, color and sound, in order; one waiting
        // is answered first, and "stop asking" lets the three go.
        let (_, long) = briefed(20.0);
        state.boards[0]["lapsed"] = Value::Null;
        let long_words = |state: &AgentState| {
            refuse_final_while_stops_open(state, &settings, &caller, &long).map(|r| r.text)
        };
        assert_eq!(
            long_words(&state).as_deref(),
            Some(
                "A final render waits for this video's stops: rough, color, sound. A draft render works now. Ask them in order: notes {action:\"checkpoint\", id:\"rough\"}."
            )
        );
        state.stops.push(json!({ "id": "C2", "kind": "rough", "status": "waiting", "question": "", "askedAt": "", "rev": 3 }));
        let refused = refuse_final_while_stops_open(&state, &settings, &caller, &long).unwrap();
        assert_eq!(
            (refused.text.as_str(), refused.next.as_deref()),
            (
                "A final render waits for this video's stops: rough (C2 waiting), color, sound. A draft render works now. C2 waits for the person in kino: notes {action:\"wait\", id:\"C2\"}.",
                Some(r#"notes {"action":"wait","id":"C2"}"#)
            )
        );
        assert_eq!(refused.data["nextCall"]["input"]["action"], "wait");
        assert_eq!(
            refused.data["stops"][0],
            json!({ "kind": "rough", "id": "C2", "status": "waiting" })
        );
        state.stops[1]["status"] = json!("approved");
        state.stops[1]["readAs"] = json!("stop asking");
        state.stop_asking = Some(json!({ "stop": "C2", "undoneAt": null }));
        assert_eq!(long_words(&state), None);
    }

    #[test]
    fn minimal_brief_steers_to_references_without_blocking_edit_or_seen_regex_loops() {
        let (mut state, doc) = briefed(15.0);
        state
            .brief
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .insert("autoSeeded".into(), json!(true));
        state.brief.as_mut().unwrap()["fields"]["ask"] =
            json!([{ "text": "Cut a 15s SaaS launch trailer", "at": "" }]);
        assert!(is_minimal_brief(&state));
        // Constructive reference study is surfaced on minimal briefs (no silent bypass),
        // without imposing regex `seen` labeling or 9-field treatment gates.
        let min_steps = order_steps(&state, &doc, true);
        assert_eq!(min_steps.len(), 1);
        assert_eq!(min_steps[0].tool, "library");
        assert_eq!(min_steps[0].input["topic"], "inspire");
        // Once 2 references are saved, minimal briefs have zero remaining compliance gates.
        state
            .extra
            .insert("references".into(), json!({ "saved": ["yt:r1", "yt:r2"] }));
        assert!(order_steps(&state, &doc, true).is_empty());
        state.extra.remove("references");

        // `refuse_out_of_order` stays skipped for minimal briefs (no `seen` regex or 9-field
        // treatment gauntlet), while `board_stop_applies`, `board_gate`, `refuse_before_board`,
        // `plan_gate`, and `refuse_draft_before_board` still honor Settings -> Stops.
        let settings = DashboardSettings::default();
        assert!(board_stop_applies(&state, &settings, &doc));
        let caller = CallerContext {
            channel: "mcp".into(),
            ..CallerContext::default()
        };
        assert!(refuse_out_of_order(&state, &caller, &doc, &NoFiles).is_none());
        assert!(board_gate(&state, &settings, &caller, &doc, false).is_some());
        assert!(plan_gate(&state, &settings, &caller, &doc).is_some());
        let mut first_build = doc.clone();
        first_build.scenes[0]
            .layers
            .push(kino_schema::create_layer_with_id(LayerType::Text, "min_t1"));
        assert!(
            refuse_before_board(
                &state,
                &settings,
                &caller,
                &kino_schema::create_document(),
                &first_build,
            )
            .is_some()
        );
        assert!(refuse_draft_before_board(&state, &settings, &caller, &doc).is_some());

        // Setting checkpoint-board to Allow releases all storyboard gates for minimal briefs.
        let mut allowed_settings = settings.clone();
        allowed_settings.approvals.insert(
            "checkpoint-board".into(),
            kino_schema::ApprovalPolicy::Allow,
        );
        assert!(!board_stop_applies(&state, &allowed_settings, &doc));
        assert!(board_gate(&state, &allowed_settings, &caller, &doc, false).is_none());
        assert!(plan_gate(&state, &allowed_settings, &caller, &doc).is_none());
        assert!(
            refuse_before_board(
                &state,
                &allowed_settings,
                &caller,
                &kino_schema::create_document(),
                &first_build,
            )
            .is_none()
        );
        assert!(refuse_draft_before_board(&state, &allowed_settings, &caller, &doc).is_none());

        // Auto mode releases a stop, but not one whose ask holds a treatment only the person picks,
        // nor one whose brief says "wait".
        let auto = DashboardSettings {
            approval_mode: kino_schema::ApprovalMode::Auto,
            ..settings.clone()
        };
        assert!(plan_gate(&state, &auto, &caller, &doc).is_none());
        assert!(open_stops(&state, &auto, &doc).is_empty());
        let mut unpicked = state.clone();
        let brief = unpicked.brief.as_mut().unwrap();
        brief["treatments"] = json!({ "list": [{ "idea": "one" }] });
        assert!(!crate::stops::goes_on_alone(&unpicked, &auto, "board"));
        unpicked.brief.as_mut().unwrap()["controls"] = json!({ "stops": { "board": "wait" } });
        assert!(board_stop_applies(&unpicked, &auto, &doc));

        // Approving a board stop also releases the storyboard gates under Ask.
        let mut approved_state = state.clone();
        approved_state.stops.push(json!({
            "id": "C1",
            "kind": "board",
            "status": "approved",
            "question": "Approve storyboard?",
            "askedAt": "2026-12-20T00:00:00Z",
            "rev": 1
        }));
        approved_state.boards.push(json!({
            "stop": "C1",
            "lapsed": null
        }));
        assert!(board_gate(&approved_state, &settings, &caller, &doc, true).is_none());
        assert!(plan_gate(&approved_state, &settings, &caller, &doc).is_none());
        assert!(
            refuse_before_board(
                &approved_state,
                &settings,
                &caller,
                &kino_schema::create_document(),
                &first_build,
            )
            .is_none()
        );
        assert!(refuse_draft_before_board(&approved_state, &settings, &caller, &doc).is_none());

        // Classic briefs without autoSeeded still follow the full order.
        state
            .brief
            .as_mut()
            .unwrap()
            .as_object_mut()
            .unwrap()
            .remove("autoSeeded");
        assert!(!is_minimal_brief(&state));
        assert!(!order_steps(&state, &doc, true).is_empty());
        assert!(board_stop_applies(&state, &settings, &doc));

        // All order.rs refusals emit a single valid-JSON call in next: and never contradict draft gate.
        let mut built_doc = doc.clone();
        built_doc.scenes[0]
            .layers
            .push(kino_schema::create_layer_with_id(LayerType::Text, "t1"));
        let r_order = refuse_out_of_order(&state, &caller, &built_doc, &NoFiles).unwrap();
        let r_board = refuse_before_board(
            &state,
            &settings,
            &caller,
            &kino_schema::create_document(),
            &built_doc,
        )
        .unwrap();
        let r_draft = refuse_draft_before_board(&state, &settings, &caller, &built_doc).unwrap();
        let r_final =
            refuse_final_while_stops_open(&state, &settings, &caller, &built_doc).unwrap();
        assert!(
            !r_final.text.contains("A draft render works now."),
            "board stop open must not promise draft render: {}",
            r_final.text
        );
        for resp in [&r_order, &r_board, &r_draft, &r_final] {
            let next = resp.next.as_deref().expect("next must be Some");
            let (_verb, json_part) = next.split_once(' ').expect("next must be '<verb> <json>'");
            let parsed: Value = serde_json::from_str(json_part)
                .unwrap_or_else(|e| panic!("next must be valid JSON ({e}): {next}"));
            assert!(parsed.is_object(), "next JSON must be object: {next}");
        }
    }

    #[test]
    fn plan_gate_holds_until_plan_or_board_is_approved() {
        let mut state = AgentState {
            brief: Some(json!({ "rev": 1, "fields": { "ask": ["trailer"] } })),
            ..Default::default()
        };
        let settings = DashboardSettings::default();
        let agent = CallerContext::default();
        let person = CallerContext {
            channel: "desktop".into(),
            ..Default::default()
        };
        let mut doc = kino_schema::create_document();
        doc.scenes[0].duration = 46.0;

        // Agent is gated before approval.
        assert!(plan_gate(&state, &settings, &agent, &doc).is_some());
        // Person bypasses the gate.
        assert!(plan_gate(&state, &settings, &person, &doc).is_none());

        // Approving the plan clears the gate.
        state.plan.approved_at = Some("2026-12-19T22:00:00Z".into());
        assert!(plan_gate(&state, &settings, &agent, &doc).is_none());

        // Passing a board stop also clears the gate.
        state.plan.approved_at = None;
        state.stops.push(json!({
            "id": "S1",
            "kind": "board",
            "status": "approved",
            "question": "Approve storyboard?",
            "askedAt": "2026-12-19T22:00:00Z",
            "rev": 1
        }));
        assert!(plan_gate(&state, &settings, &agent, &doc).is_none());
    }
}
