//! The direction lock (the original's directionLock, lockCall and lockNeeded): past a rough first
//! pass (over 30 layers), a briefed video locks its direction before anything else, a story spine
//! and a style bible the person approved, or a waiver with a reason. The step's call is drafted from
//! what is saved (the spec, the deck's cards, the picked treatment, and any sketch-picked fonts)
//! so the agent fills in names and times.

use std::collections::HashSet;
use std::sync::LazyLock;

use kino_schema::Document;
use kino_store::{AgentState, HouseMemoryRecord};
use regex_lite::Regex;
use serde_json::{Map, Value, json};

use crate::brief_save::{brief_call, has_brief, truthy};

/// Past this many layers a video is more than a rough first pass.
pub(crate) const ROUGH_LAYERS: usize = 30;
/// Number of most recent house-memory projects to steer fonts away from.
pub(crate) const RECENT_HOUSE_PROJECTS: usize = 15;
const IDEA_SPINE: [&str; 6] = ["hook", "problem", "turn", "signature", "payoff", "end"];
const APPROVING: &str = "<their words approving it>";

/// The faces each kind of edit offers: what the kind is, and its
/// curated pairs as (display, caption) families drawn from the open-foundry catalog
/// (`assets/foundry-fonts.json`, `font_catalog.rs`) paired with clean readable body faces.
struct KindFaces {
    about: &'static str,
    pairs: &'static [(&'static str, &'static str)],
}

const ALL_KIND_NAMES: [&str; 4] = ["music", "lyric", "captions", "product"];

const MUSIC_PAIRS: &[(&str, &str)] = &[
    ("Big Shoulders", "Instrument Sans"),
    ("Anybody", "Schibsted Grotesk"),
    ("Commune Nuit Debout", "Absans"),
    ("Mattone", "Commit Mono"),
    ("Lment", "Necto Mono"),
    ("Boeticher", "Ronzino"),
    ("Trickster", "Apfel Grotezk"),
    ("Typefesse", "Departure Mono"),
];

const LYRIC_PAIRS: &[(&str, &str)] = &[
    ("Bodoni Moda", "Syne"),
    ("Young Serif", "Familjen Grotesk"),
    ("Mazius Display", "Absans"),
    ("Ortica", "Ronzino"),
    ("Sinistre", "Apfel Grotezk"),
    ("Daubenton", "Commit Mono"),
    ("Victorianna", "Sporting Grotesque"),
    ("Mourier", "Necto Mono"),
];

const CAPTIONS_PAIRS: &[(&str, &str)] = &[
    ("Syne", "Familjen Grotesk"),
    ("Gloock", "Schibsted Grotesk"),
    ("Apfel Grotezk", "Absans"),
    ("Ronzino", "Commit Mono"),
    ("Sporting Grotesque", "Necto Mono"),
    ("Ribes", "Instrument Sans"),
];

/// Curated display+body pairings for product, SaaS, app, and trailer edits: 16 non-overlapping
/// pairs drawing display and mono/grotesk faces from the 41-face open-foundry catalog
/// (`assets/foundry-fonts.json`) so consecutive trailers do not recycle the same 2 pairs.
const PRODUCT_PAIRS: &[(&str, &str)] = &[
    ("Sporting Grotesque", "Absans"),
    ("Apfel Grotezk", "Commit Mono"),
    ("Ronzino", "Necto Mono"),
    ("Ribes", "Instrument Sans"),
    ("Mattone", "Hanken Grotesk"),
    ("Mazius Display", "Schibsted Grotesk"),
    ("Ortica", "Familjen Grotesk"),
    ("Coconat", "DM Sans"),
    ("Sprat", "Work Sans"),
    ("Format 1452", "Manrope"),
    ("Messapia", "Karla"),
    ("Aujournuit Condensed", "Plus Jakarta Sans"),
    ("Halibut", "Geist"),
    ("Sneaky Times", "Departure Mono"),
    ("Unbounded", "Courrrier"),
    ("Syne", "Space Grotesk"),
];

fn kind_faces(kind: &str) -> Option<KindFaces> {
    Some(match kind {
        "music" => KindFaces {
            about: "a hard music edit (cut on the beat, AMV, hype)",
            pairs: MUSIC_PAIRS,
        },
        "lyric" => KindFaces {
            about: "a lyric or kinetic type video",
            pairs: LYRIC_PAIRS,
        },
        "captions" => KindFaces {
            about: "spoken-word captions (podcast, talk, interview)",
            pairs: CAPTIONS_PAIRS,
        },
        "product" => KindFaces {
            about: "a product, car or app spot, or a trailer",
            pairs: PRODUCT_PAIRS,
        },
        _ => return None,
    })
}

/// Sort house memory records newest-first using parsed RFC3339 timestamps (falling back to
/// lexicographic string order only when a timestamp cannot be parsed).
pub(crate) fn sort_house_newest_first(house: &[HouseMemoryRecord]) -> Vec<&HouseMemoryRecord> {
    let mut sorted: Vec<&HouseMemoryRecord> = house.iter().collect();
    sorted.sort_by(|a, b| {
        let ta = chrono::DateTime::parse_from_rfc3339(&a.saved_at)
            .ok()
            .map(|dt| dt.timestamp_millis());
        let tb = chrono::DateTime::parse_from_rfc3339(&b.saved_at)
            .ok()
            .map(|dt| dt.timestamp_millis());
        tb.cmp(&ta).then_with(|| b.saved_at.cmp(&a.saved_at))
    });
    sorted
}

/// Lowercased font families recorded in the newest `max_projects` house memory records.
pub(crate) fn recent_house_fonts(
    house: &[HouseMemoryRecord],
    max_projects: usize,
) -> HashSet<String> {
    let sorted = sort_house_newest_first(house);
    let mut used = HashSet::new();
    for record in sorted.into_iter().take(max_projects) {
        if let Some(fam) = record
            .type_sig
            .as_ref()
            .and_then(|t| t.get("family"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|f| !f.is_empty() && *f != "unknown")
        {
            used.insert(fam.to_ascii_lowercase());
        }
        if let Some(list) = record.extra.get("fonts").and_then(Value::as_array) {
            for fam in list.iter().filter_map(Value::as_str) {
                let lower = fam.trim().to_ascii_lowercase();
                if !lower.is_empty() && lower != "unknown" {
                    used.insert(lower);
                }
            }
        }
    }
    used
}

/// Rank a kind's font pairs so pairs unused in `recent_fonts` come first; if every pair of this
/// kind was used recently, fall back to unused pairs from other kinds before repeating.
pub(crate) fn ranked_kind_pairs(
    kind: &str,
    recent_fonts: &HashSet<String>,
) -> Option<(&'static str, Vec<(&'static str, &'static str)>)> {
    let entry = kind_faces(kind)?;
    let overlap = |pair: &(&'static str, &'static str)| -> usize {
        usize::from(recent_fonts.contains(&pair.0.to_ascii_lowercase()))
            + usize::from(recent_fonts.contains(&pair.1.to_ascii_lowercase()))
    };
    let mut pairs: Vec<(&'static str, &'static str)> = entry.pairs.to_vec();
    if recent_fonts.is_empty() {
        return Some((entry.about, pairs));
    }
    let fresh_in_kind: Vec<(&'static str, &'static str)> =
        pairs.iter().copied().filter(|p| overlap(p) == 0).collect();
    if !fresh_in_kind.is_empty() {
        return Some((entry.about, fresh_in_kind));
    }
    let fresh_display_in_kind: Vec<(&'static str, &'static str)> = pairs
        .iter()
        .copied()
        .filter(|p| !recent_fonts.contains(&p.0.to_ascii_lowercase()))
        .collect();
    if !fresh_display_in_kind.is_empty() {
        return Some((entry.about, fresh_display_in_kind));
    }
    let mut fresh_other: Vec<(&'static str, &'static str)> = Vec::new();
    for other_kind in ALL_KIND_NAMES {
        if other_kind == kind {
            continue;
        }
        if let Some(other) = kind_faces(other_kind) {
            for &pair in other.pairs {
                if overlap(&pair) == 0 && !fresh_other.contains(&pair) {
                    fresh_other.push(pair);
                }
            }
        }
    }
    if !fresh_other.is_empty() {
        fresh_other.truncate(2);
        return Some((entry.about, fresh_other));
    }
    pairs.sort_by_key(|p| overlap(p));
    Some((entry.about, pairs))
}

/// Extract display and optional caption font families from an op object.
fn fonts_from_op(op: &Value) -> Vec<String> {
    let mut found = Vec::new();
    let candidates = [
        op.pointer("/properties/fontFamily"),
        op.pointer("/properties/font/family"),
        op.pointer("/layer/fontFamily"),
        op.pointer("/layer/font/family"),
        op.get("fontFamily"),
        op.pointer("/font/family"),
    ];
    for val in candidates.into_iter().flatten() {
        if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            let s = s.to_string();
            if !found
                .iter()
                .any(|existing: &String| existing.eq_ignore_ascii_case(&s))
            {
                found.push(s);
            }
        }
    }
    found
}

/// Extract font families from the most recently picked sketch/try round (or `extra["sketchFont"]`).
pub(crate) fn sketch_picked_fonts(state: &AgentState) -> Option<(String, Option<String>)> {
    if let Some(rounds) = state.extra.get("tries").and_then(Value::as_array) {
        for round in rounds.iter().rev() {
            if round.get("status").and_then(Value::as_str) != Some("picked") {
                continue;
            }
            let kind = round.get("kind").and_then(Value::as_str).unwrap_or("");
            if kind != "sketch" && kind != "try" {
                continue;
            }
            let Some(pick) = round.get("pick").and_then(Value::as_str) else {
                continue;
            };
            let Some(option) = round
                .get("options")
                .and_then(Value::as_array)
                .and_then(|opts| {
                    opts.iter().find(|o| {
                        o.get("letter")
                            .and_then(Value::as_str)
                            .is_some_and(|l| l.eq_ignore_ascii_case(pick))
                    })
                })
            else {
                continue;
            };
            // Direct font fields on the picked option.
            if let Some(fonts_obj) = option.get("fonts").and_then(Value::as_object) {
                let display = fonts_obj
                    .get("display")
                    .and_then(|d| d.get("family").or(Some(d)))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                let caption = fonts_obj
                    .get("caption")
                    .and_then(|c| c.get("family").or(Some(c)))
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(String::from);
                if let Some(disp) = display {
                    return Some((disp, caption));
                }
                // Explicit `fonts` object without a display font (e.g. caption-only) must not
                // promote the caption font to display.
                return None;
            }
            for key in ["fontFamily", "font"] {
                if let Some(s) = option
                    .get(key)
                    .and_then(Value::as_str)
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    return Some((s.to_string(), None));
                }
            }
            // Fonts carried inside the picked option's ops (never promote caption-only ops to display).
            if let Some(ops) = option.get("ops").and_then(Value::as_array) {
                let mut display_fonts = Vec::new();
                let mut caption_fonts = Vec::new();
                for op in ops {
                    let is_caption_op = ["name", "role", "id"]
                        .into_iter()
                        .filter_map(|k| {
                            op.pointer(&format!("/layer/{k}"))
                                .or_else(|| op.pointer(&format!("/properties/{k}")))
                                .or_else(|| op.get(k))
                                .and_then(Value::as_str)
                        })
                        .any(|s| {
                            let lower = s.to_ascii_lowercase();
                            lower.contains("caption") || lower.contains("subtitle")
                        });
                    for fam in fonts_from_op(op) {
                        let target = if is_caption_op {
                            &mut caption_fonts
                        } else {
                            &mut display_fonts
                        };
                        if !target
                            .iter()
                            .any(|existing: &String| existing.eq_ignore_ascii_case(&fam))
                        {
                            target.push(fam);
                        }
                    }
                }
                if let Some(display) = display_fonts.first().cloned() {
                    let caption = caption_fonts
                        .into_iter()
                        .find(|c| !c.eq_ignore_ascii_case(&display))
                        .or_else(|| display_fonts.get(1).cloned());
                    return Some((display, caption));
                }
            }
        }
    }
    if let Some(val) = state.extra.get("sketchFont") {
        if let Some(s) = val.as_str().map(str::trim).filter(|s| !s.is_empty()) {
            return Some((s.to_string(), None));
        }
        if let Some(obj) = val.as_object() {
            let display = obj
                .get("display")
                .or_else(|| obj.get("family"))
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            let caption = obj
                .get("caption")
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(String::from);
            if let Some(disp) = display {
                return Some((disp, caption));
            }
        }
    }
    None
}

/// The kind of edit words describe, tried in the original's order.
fn edit_kind(text: &str) -> Option<&'static str> {
    static KIND_WORDS: LazyLock<Vec<(&str, Regex)>> = LazyLock::new(|| {
        [
            ("lyric", r"(?i)\blyric|kinetic type|\bchorus\b|\bverse\b|sing-?along"),
            ("captions", r"(?i)caption|subtitle|podcast|interview|talking head|\bspeech\b"),
            ("product", r"(?i)\bproduct|trailer|\bspots?\b|commercial|\bads?\b|launch|promo|\bcars?\b|\bdriv|\bapp\b"),
            ("music", r"(?i)hard edit|\bamv\b|\bbeats?\b|phonk|\bhype\b|\bdrop\b|anime|\bfight|montage|music edit"),
        ]
        .into_iter()
        .map(|(kind, pattern)| (kind, Regex::new(pattern).unwrap()))
        .collect()
    });
    KIND_WORDS
        .iter()
        .find(|(_, pattern)| pattern.is_match(text))
        .map(|(kind, _)| *kind)
}

/// The brief's own words, joined.
pub(crate) fn brief_words(brief: &Value) -> String {
    [
        "ask",
        "message",
        "look_sound",
        "made_from",
        "about",
        "plays_on",
        "idea",
    ]
    .iter()
    .map(|name| brief["fields"][name]["text"].as_str().unwrap_or(""))
    .collect::<Vec<_>>()
    .join("\n")
}

fn non_empty_list(value: &Value) -> bool {
    value.as_array().is_some_and(|list| !list.is_empty())
}

fn non_empty_map(value: &Value) -> bool {
    value.as_object().is_some_and(|map| !map.is_empty())
}

fn has_text(value: &Value) -> bool {
    value.as_str().is_some_and(|text| !text.trim().is_empty())
}

/// Returns the first non-null value in `values`.
fn first_set<'a>(values: &[&'a Value]) -> &'a Value {
    values
        .iter()
        .find(|value| !value.is_null())
        .copied()
        .unwrap_or(&Value::Null)
}

/// A film asks its style bible for fonts once it has words: a text layer (or no project to read).
pub(crate) fn has_words(doc: Option<&Document>) -> bool {
    doc.is_none_or(|doc| {
        (doc.scenes.iter().flat_map(|scene| &scene.layers))
            .any(|layer| layer.layer_type == kino_schema::LayerType::Text)
    })
}

/// "missing" (no spine, fonts, or idea and signature when the idea rule holds), "unapproved", or
/// "locked" (the person's quote, or a waiver with a reason).
pub(crate) fn direction_lock(spec: &Value, brief: &Value, words: bool) -> &'static str {
    if !non_empty_list(&spec["spine"]) || (words && !non_empty_map(&spec["fonts"])) {
        return "missing";
    }
    let idea_rule = truthy(&brief["treatments"]["picked"])
        || !spec["idea"].is_null()
        || !spec["signatures"].is_null();
    if idea_rule && !(has_text(&spec["idea"]) && non_empty_list(&spec["signatures"])) {
        return "missing";
    }
    let yours = spec["by"] == "you" && has_text(&spec["quote"]);
    if yours || has_text(&spec["waived"]) {
        "locked"
    } else {
        "unapproved"
    }
}

fn only_words(subject: bool) -> &'static str {
    if subject {
        "only this subject and its footage"
    } else {
        "only this product"
    }
}

fn style_call(style: Map<String, Value>) -> Value {
    let mut fields = Map::new();
    fields.insert("style".into(), Value::Object(style));
    brief_call(fields)
}

/// The lock call: notes brief with the style spec plus a spine and a style bible drafted from what
/// is saved, or only the idea and its signature when there is no idea yet or the bible is saved;
/// with `approve`, just the person's approval.
#[cfg(test)]
pub(crate) fn lock_call(state: &AgentState, subject: bool, approve: bool) -> Value {
    lock_call_with_house(state, subject, approve, &[])
}

/// Like [`lock_call`], filtering/rotating font proposals away from fonts used in the last
/// `RECENT_HOUSE_PROJECTS` house memory records and carrying over any sketch-picked fonts.
pub(crate) fn lock_call_with_house(
    state: &AgentState,
    subject: bool,
    approve: bool,
    house: &[HouseMemoryRecord],
) -> Value {
    let brief = state.brief.as_ref().unwrap_or(&Value::Null);
    let saved = &brief["style"];
    if approve {
        return style_call(
            json!({ "by": "you", "quote": APPROVING })
                .as_object()
                .cloned()
                .unwrap_or_default(),
        );
    }
    let cards: Vec<Value> = state
        .deck
        .as_ref()
        .and_then(|deck| deck["cards"].as_array())
        .map(|cards| {
            cards
                .iter()
                .map(|card| {
                    if card["tag"].is_null() {
                        card
                    } else {
                        &card["tag"]
                    }
                })
                .filter(|tag| tag.is_string())
                .take(3)
                .cloned()
                .collect()
        })
        .unwrap_or_default();
    let picked = brief["treatments"]
        .get("picked")
        .filter(|p| truthy(p))
        .and_then(|_| crate::treatments::picked_entry(&brief["treatments"]));
    let only = only_words(subject);
    let idea = first_set(&[&saved["idea"], &brief["fields"]["idea"]["text"]]).clone();
    let idea = if idea.is_null() && picked.is_some() {
        json!(format!("<one sentence: what {only} can show>"))
    } else {
        idea
    };
    let beat = match saved["spine"].as_array() {
        Some(spine) => spine.iter().position(|entry| entry["role"] == "signature"),
        None => IDEA_SPINE.iter().position(|role| *role == "signature"),
    }
    .unwrap_or(0);
    let signatures = if saved["signatures"].is_null() {
        json!([{
            "beat": beat,
            "what": picked.map_or(json!("<the designed moment>"), |p| p["move"].clone()),
            "source": picked.map_or(json!("<the material it uses, and the moment>"), |p| p.get("source").cloned().unwrap_or(Value::Null)),
            "why": format!("<why {only} can show it>"),
        }])
    } else {
        saved["signatures"].clone()
    };
    let bible_saved = non_empty_list(&saved["spine"]) && non_empty_map(&saved["fonts"]);
    let by_set = truthy(&saved["by"]);
    let mut yours = Map::new();
    if saved["by"] == "you" {
        yours.insert("by".into(), json!("you"));
        yours.insert("quote".into(), json!(APPROVING));
    }
    if bible_saved || idea.is_null() {
        let mut style = Map::new();
        let idea = if idea.is_null() {
            json!(format!(
                "<one sentence: what {only} can show, from its real material>"
            ))
        } else {
            idea
        };
        style.insert("idea".into(), idea);
        style.insert("signatures".into(), signatures);
        if by_set {
            style.extend(yours);
        } else {
            style.insert("by".into(), json!("guessed"));
        }
        return style_call(style);
    }
    let sketch_fonts = sketch_picked_fonts(state);
    let recent_fonts = recent_house_fonts(house, RECENT_HOUSE_PROJECTS);
    let kind_type = saved["type"]
        .as_str()
        .map(String::from)
        .or_else(|| crate::treatments::picked_type(brief.get("treatments")));
    let kind = if sketch_fonts.is_none() && kind_type.is_none() {
        edit_kind(&brief_words(brief)).and_then(|k| ranked_kind_pairs(k, &recent_fonts))
    } else {
        None
    };
    let family = kind_type.map_or("<font>".to_string(), |t| format!("<font for: {t}>"));
    let offer = |caption: bool| match (&sketch_fonts, &kind) {
        (Some((display, cap)), _) => {
            if caption {
                cap.clone().unwrap_or_else(|| display.clone())
            } else {
                display.clone()
            }
        }
        (None, Some((about, pairs))) => format!(
            "<font: the face your references show; else for {about}: {}>",
            pairs
                .iter()
                .take(2)
                .map(|(display, cap)| if caption { *cap } else { *display })
                .collect::<Vec<_>>()
                .join(" or ")
        ),
        (None, None) => family.clone(),
    };
    let fonts = json!({
        "caption": { "family": offer(true), "size": "<px>" },
        "display": { "family": offer(false), "size": "<px>" },
    });
    let mut style = Map::new();
    for list in ["wants", "avoids"] {
        if non_empty_list(&saved[list]) {
            style.insert(list.into(), saved[list].clone());
        }
    }
    let mut moves = Map::new();
    let tags = if cards.is_empty() {
        vec![json!("<technique>")]
    } else {
        cards.clone()
    };
    moves.insert(
        "moves".into(),
        Value::Array(
            tags.into_iter()
                .map(|tag| json!({ "tag": tag, "where": "<where it recurs>" }))
                .collect(),
        ),
    );
    if !cards.is_empty() {
        let mut sources = saved["sources"].as_object().cloned().unwrap_or_default();
        sources.insert("moves".into(), json!("dealt"));
        moves.insert("sources".into(), Value::Object(sources));
    }
    let logo = (!subject).then(|| json!({ "asset": "<logo layer>", "max": 2 }));
    if non_empty_list(&saved["spine"]) {
        if !truthy(&saved["idea"]) {
            style.insert("idea".into(), idea);
        }
        if saved["signatures"].is_null() {
            style.insert("signatures".into(), signatures);
        }
        style.insert("fonts".into(), fonts);
        if !non_empty_list(&saved["moves"]) {
            style.extend(moves);
        }
        if let Some(logo) = logo.filter(|_| !truthy(&saved["logo"])) {
            style.insert("logo".into(), logo);
        }
        if by_set {
            style.extend(yours);
        } else {
            style.insert("by".into(), json!("guessed"));
        }
        return style_call(style);
    }
    style.insert("idea".into(), idea);
    style.insert("signatures".into(), signatures);
    style.insert(
        "spine".into(),
        Value::Array(
            IDEA_SPINE
                .iter()
                .map(|role| json!({ "role": role, "from": "<s>", "to": "<s>", "uses": ["<layer or media>"], "purpose": format!("<what the {role} does>") }))
                .collect(),
        ),
    );
    style.insert("fonts".into(), fonts);
    style.extend(moves);
    if let Some(logo) = logo {
        style.insert("logo".into(), logo);
    }
    style.insert("by".into(), json!("guessed"));
    style.extend(yours);
    style_call(style)
}

/// Everything the lock still needs, in one list (lockNeeded's `left`): with the direction missing,
/// the idea, its signature, the spine and the fonts the bible lacks; then always the person's
/// approval or a waiver with a reason.
pub(crate) fn lock_left(state: &AgentState, doc: Option<&Document>) -> Vec<&'static str> {
    let empty = Value::Null;
    let brief = state.brief.as_ref().unwrap_or(&empty);
    let style = &brief["style"];
    let mut left = Vec::new();
    let words = has_words(doc);
    if direction_lock(style, brief, words) == "missing" {
        let no_idea = !truthy(first_set(&[
            &style["idea"],
            &brief["fields"]["idea"]["text"],
            &brief["treatments"]["picked"],
        ]));
        if !has_text(&style["idea"]) && !has_text(&brief["fields"]["idea"]["text"]) {
            left.push("idea");
        }
        if no_idea || !non_empty_list(&style["signatures"]) {
            left.push("signature");
        }
        if !non_empty_list(&style["spine"]) {
            left.push("spine");
        }
        if words && !non_empty_map(&style["fonts"]) {
            left.push("fonts");
        }
    }
    left.push("approval or waiver");
    left
}

/// The lock step and its call when the video is past a rough first pass and its direction is not
/// locked, else None.
#[cfg(test)]
pub(crate) fn lock_needed(
    state: &AgentState,
    doc: Option<&Document>,
    layers: usize,
) -> Option<(String, Value)> {
    lock_needed_with_house(state, doc, layers, &[])
}

/// Like [`lock_needed`], steering drafted font proposals away from `house` records.
pub(crate) fn lock_needed_with_house(
    state: &AgentState,
    doc: Option<&Document>,
    layers: usize,
    house: &[HouseMemoryRecord],
) -> Option<(String, Value)> {
    let brief = state.brief.as_ref()?;
    if !has_brief(Some(brief)) || layers <= ROUGH_LAYERS {
        return None;
    }
    let style = &brief["style"];
    let words = has_words(doc);
    let lock = direction_lock(style, brief, words);
    if lock == "locked" {
        return None;
    }
    let subject = doc.is_some_and(|doc| crate::order::is_subject_edit(state, doc));
    if lock == "unapproved" {
        return Some((
            "play spine + style bible back; save their approval (no one watching: style {waived:\"<why>\"} instead)".into(),
            lock_call_with_house(state, subject, true, house),
        ));
    }
    let no_idea = !truthy(first_set(&[
        &style["idea"],
        &brief["fields"]["idea"]["text"],
        &brief["treatments"]["picked"],
    ]));
    let fonts_done = !words || non_empty_map(&style["fonts"]);
    let only_idea = no_idea || (non_empty_list(&style["spine"]) && fonts_done);
    let what = if only_idea {
        "idea + signature"
    } else if non_empty_list(&style["spine"]) {
        "style bible"
    } else {
        "spine + style bible"
    };
    let mut call = lock_call_with_house(state, subject, false, house);
    if !words && let Some(style) = call.pointer_mut("/input/fields/style") {
        style.as_object_mut().map(|style| style.remove("fonts"));
    }
    Some((
        format!("lock direction: {what} ({layers} layers built)"),
        call,
    ))
}

/// Resolve a `(display, body)` open-foundry font pair matched to `type_dna`, excluding families
/// used in recent `HouseMemory` projects for `doc`.
pub(crate) fn resolve_dna_font_pair(
    svc: &crate::AgentService,
    doc: &Document,
    type_dna: &kino_schema::TypeDna,
    kept_fonts: Option<&kino_text::FontRegistry>,
) -> (
    crate::font_like::FoundryTypeMatch,
    crate::font_like::FoundryTypeMatch,
) {
    let house = svc.house().others(&doc.id, Some(&doc.name));
    let recent = recent_house_fonts(&house, RECENT_HOUSE_PROJECTS);
    let foundry = crate::font_like::load_foundry_catalog(svc);
    crate::font_like::match_foundry_pair_for_type_dna(type_dna, &foundry, kept_fonts, &recent)
}

/// Rewrite a `set_font {from:"dna", ref?, layers?, scene?}` op into concrete `set_font` ops
/// targeting the scene's display and/or body text layers with ink-matched open-foundry faces.
pub(crate) fn expand_set_font_from_dna(
    svc: &crate::AgentService,
    doc: &Document,
    op: &Value,
    state: &AgentState,
    active_dna: Option<&kino_schema::DirectionDna>,
    kept_fonts: Option<&kino_text::FontRegistry>,
) -> Result<(Vec<Value>, String), String> {
    let (dna, source_label) =
        crate::footage_compose::resolve_direction_dna(svc, state, op, active_dna)?;
    let (display, body) = resolve_dna_font_pair(svc, doc, &dna.typography, kept_fonts);

    let scene_id = op
        .get("sceneId")
        .or_else(|| op.get("scene"))
        .and_then(Value::as_str)
        .map(str::to_string)
        .or_else(|| doc.scenes.first().map(|s| s.id.clone()))
        .ok_or_else(|| "set_font {from:\"dna\"}: project has no scene.".to_string())?;
    let scene = doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| format!("set_font {{from:\"dna\"}}: no scene \"{scene_id}\"."))?;

    // Explicit layers if provided; otherwise split all text layers in the scene into display vs body.
    let explicit_layers: Vec<String> = op
        .get("layerIds")
        .or_else(|| op.get("layers"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(Value::as_str)
                .map(str::to_string)
                .collect()
        })
        .unwrap_or_else(|| {
            op.get("layerId")
                .or_else(|| op.get("layer"))
                .and_then(Value::as_str)
                .map(|id| vec![id.to_string()])
                .unwrap_or_default()
        });

    let mut out_ops = Vec::new();
    if !explicit_layers.is_empty() {
        out_ops.push(json!({
            "type": "set_font",
            "sceneId": scene.id,
            "layerIds": explicit_layers,
            "family": display.family,
            "weight": display.weight,
            "style": display.style,
        }));
    } else {
        let mut display_ids = Vec::new();
        let mut body_ids = Vec::new();
        for layer in &scene.layers {
            if layer.layer_type != kino_schema::LayerType::Text {
                continue;
            }
            let is_body = matches!(
                layer.role,
                Some(kino_schema::LayerRole::Caption | kino_schema::LayerRole::Body)
            ) || (layer.role.is_none() && layer.font_size < 44.0);
            if is_body {
                body_ids.push(layer.id.clone());
            } else {
                display_ids.push(layer.id.clone());
            }
        }
        if !display_ids.is_empty() {
            out_ops.push(json!({
                "type": "set_font",
                "sceneId": scene.id,
                "layerIds": display_ids,
                "family": display.family,
                "weight": display.weight,
                "style": display.style,
            }));
        }
        if !body_ids.is_empty() {
            out_ops.push(json!({
                "type": "set_font",
                "sceneId": scene.id,
                "layerIds": body_ids,
                "family": body.family,
                "weight": body.weight,
                "style": body.style,
            }));
        }
    }

    let note = format!(
        "set_font from {source_label}: display {} {} (distance {}), body {} {}",
        display.family, display.weight as i64, display.distance, body.family, body.weight as i64
    );
    Ok((out_ops, note))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn briefed(style: Value) -> AgentState {
        AgentState {
            brief: Some(json!({
                "rev": 2,
                "fields": { "ask": { "text": "a hard edit of the race, AMV style", "by": "you" } },
                "style": style,
            })),
            ..AgentState::default()
        }
    }

    #[test]
    fn past_a_rough_pass_the_direction_locks_with_a_drafted_bible_then_the_persons_approval() {
        let state =
            briefed(json!({ "idea": "the slowest car wins", "signatures": [{ "beat": 3 }] }));
        assert!(lock_needed(&state, None, ROUGH_LAYERS).is_none());
        let (step, call) = lock_needed(&state, None, 31).unwrap();
        assert_eq!(
            step,
            "lock direction: spine + style bible (31 layers built)"
        );
        let style = &call["input"]["fields"]["style"];
        assert_eq!(style["spine"].as_array().unwrap().len(), 6);
        assert_eq!(style["spine"][3]["purpose"], "<what the signature does>");
        assert_eq!(
            style["fonts"]["display"]["family"],
            "<font: the face your references show; else for a hard music edit (cut on the beat, AMV, hype): Big Shoulders or Anybody>"
        );
        assert_eq!(style["logo"], json!({ "asset": "<logo layer>", "max": 2 }));
        assert_eq!(style["by"], "guessed");

        let mut bible = briefed(json!({
            "idea": "the slowest car wins", "signatures": [{ "beat": 3 }],
            "spine": [{ "role": "hook" }], "fonts": { "display": { "family": "Syne" } },
        }));
        let (step, call) = lock_needed(&bible, None, 40).unwrap();
        assert!(step.starts_with("play spine + style bible back"));
        assert_eq!(
            call["input"]["fields"]["style"],
            json!({ "by": "you", "quote": APPROVING })
        );
        bible.brief.as_mut().unwrap()["style"]["waived"] = json!("no one is watching");
        assert!(lock_needed(&bible, None, 40).is_none());
    }

    #[test]
    fn sketch_picked_fonts_carry_into_story_lock() {
        let mut state = briefed(json!({ "idea": "drift lines", "signatures": [{ "beat": 3 }] }));
        state.extra.insert(
            "tries".to_string(),
            json!([{
                "id": "T1",
                "kind": "sketch",
                "status": "picked",
                "pick": "B",
                "options": [
                    { "letter": "A", "name": "Wide", "ops": [{ "op": "update_layer", "properties": { "fontFamily": "Unbounded" } }] },
                    { "letter": "B", "name": "Editorial", "ops": [
                        { "op": "update_layer", "properties": { "fontFamily": "Bodoni Moda" } },
                        { "op": "update_layer", "properties": { "fontFamily": "Familjen Grotesk" } }
                    ]}
                ]
            }]),
        );
        let call = lock_call(&state, false, false);
        let fonts = &call["input"]["fields"]["style"]["fonts"];
        assert_eq!(fonts["display"]["family"], json!("Bodoni Moda"));
        assert_eq!(fonts["caption"]["family"], json!("Familjen Grotesk"));

        // Caption-only fonts object must NOT promote caption font to display.
        let mut cap_obj = briefed(json!({ "idea": "drift lines", "signatures": [{ "beat": 3 }] }));
        cap_obj.extra.insert(
            "tries".to_string(),
            json!([{
                "id": "T2",
                "kind": "sketch",
                "status": "picked",
                "pick": "A",
                "options": [{
                    "letter": "A",
                    "fonts": { "caption": { "family": "Inter" } },
                    "ops": [{ "op": "add_layer", "layer": { "name": "Title", "fontFamily": "Syne" } }]
                }]
            }]),
        );
        assert_eq!(sketch_picked_fonts(&cap_obj), None);

        // Caption-only op must NOT promote caption font to display.
        let mut cap_ops = briefed(json!({ "idea": "drift lines", "signatures": [{ "beat": 3 }] }));
        cap_ops.extra.insert(
            "tries".to_string(),
            json!([{
                "id": "T3",
                "kind": "sketch",
                "status": "picked",
                "pick": "A",
                "options": [{
                    "letter": "A",
                    "ops": [{ "op": "update_layer", "name": "CaptionLine", "properties": { "fontFamily": "Inter" } }]
                }]
            }]),
        );
        assert_eq!(sketch_picked_fonts(&cap_ops), None);

        // Unpicked sketch must be ignored.
        let mut unpicked = briefed(json!({ "idea": "drift lines", "signatures": [{ "beat": 3 }] }));
        unpicked.extra.insert(
            "tries".to_string(),
            json!([{
                "id": "T4",
                "kind": "sketch",
                "status": "open",
                "options": [{ "letter": "A", "fonts": { "display": { "family": "Syne" } } }]
            }]),
        );
        assert_eq!(sketch_picked_fonts(&unpicked), None);
    }

    #[test]
    fn sort_house_newest_first_handles_mixed_timezone_offsets() {
        let rec = |id: &str, saved_at: &str| HouseMemoryRecord {
            project_id: id.to_string(),
            name: id.to_string(),
            family: id.to_string(),
            rev: 1,
            sig_version: 2,
            saved_at: saved_at.to_string(),
            moments: Vec::new(),
            struct_version: None,
            structure: None,
            type_version: None,
            type_sig: None,
            extra: Default::default(),
        };
        let house = vec![
            rec("utc-noon", "2026-01-01T12:00:00Z"),
            // 10:00-08:00 == 18:00Z, which is NEWER than 12:00Z even though "10" < "12" lexicographically.
            rec("la-morning", "2026-01-01T10:00:00-08:00"),
            rec("tokyo-old", "2026-01-01T19:00:00+09:00"), // 10:00Z (oldest)
        ];
        let ordered: Vec<&str> = sort_house_newest_first(&house)
            .into_iter()
            .map(|r| r.project_id.as_str())
            .collect();
        assert_eq!(ordered, vec!["la-morning", "utc-noon", "tokyo-old"]);
    }

    #[test]
    fn house_memory_rotates_kind_faces_using_recent_window_and_product_catalog_does_not_repeat() {
        assert_eq!(RECENT_HOUSE_PROJECTS, 15);
        let rec = |id: &str, saved_at: &str, fonts: Vec<&str>| HouseMemoryRecord {
            project_id: id.to_string(),
            name: id.to_string(),
            family: id.to_string(),
            rev: 1,
            sig_version: 2,
            saved_at: saved_at.to_string(),
            moments: Vec::new(),
            struct_version: None,
            structure: None,
            type_version: Some(1),
            type_sig: Some(json!({ "family": fonts[0] })),
            extra: std::iter::once(("fonts".to_string(), json!(fonts))).collect(),
        };

        // 16th-oldest project ages out once RECENT_HOUSE_PROJECTS (15) newer projects exist.
        let mut house = vec![rec("oldest", "2026-01-01T00:00:00Z", vec!["big shoulders"])];
        for i in 1..=RECENT_HOUSE_PROJECTS {
            house.push(rec(
                &format!("p{i}"),
                &format!("2026-02-{:02}T00:00:00Z", i),
                vec!["anybody"],
            ));
        }
        let recent = recent_house_fonts(&house, RECENT_HOUSE_PROJECTS);
        assert!(
            !recent.contains("big shoulders"),
            "16th-oldest project should age out"
        );
        assert!(recent.contains("anybody"));
        let (_, pairs) = ranked_kind_pairs("music", &recent).expect("music pairs");
        assert_eq!(pairs[0], ("Big Shoulders", "Instrument Sans"));

        // If every pair in `music` was used in the recent window, fall back to fresh pairs from
        // other kinds.
        let all_music_used: Vec<HouseMemoryRecord> = MUSIC_PAIRS
            .iter()
            .enumerate()
            .map(|(idx, (d, c))| {
                rec(
                    &format!("m{idx}"),
                    &format!("2026-04-{:02}T00:00:00Z", idx + 1),
                    vec![d, c],
                )
            })
            .collect();
        let recent_music = recent_house_fonts(&all_music_used, RECENT_HOUSE_PROJECTS);
        let (_, fallback) = ranked_kind_pairs("music", &recent_music).expect("fallback pairs");
        assert!(
            fallback
                .iter()
                .all(|(d, c)| !recent_music.contains(&d.to_ascii_lowercase())
                    && !recent_music.contains(&c.to_ascii_lowercase())),
            "expected unused fallback pairs, got {fallback:?}"
        );

        // Across 12 consecutive product/SaaS trailers, direction_lock produces >= 10 distinct
        // non-repeating (display, body) font pairs.
        let mut prod_house: Vec<HouseMemoryRecord> = Vec::new();
        let mut picked_pairs: Vec<(&'static str, &'static str)> = Vec::new();
        let mut unique_pairs: HashSet<(&'static str, &'static str)> = HashSet::new();
        for i in 1..=12usize {
            let recent_prod = recent_house_fonts(&prod_house, RECENT_HOUSE_PROJECTS);
            let (_, candidates) =
                ranked_kind_pairs("product", &recent_prod).expect("product pairs");
            let pair = candidates[0];
            assert!(
                unique_pairs.insert(pair),
                "project {i} repeated font pair {pair:?} after {picked_pairs:?}"
            );
            picked_pairs.push(pair);
            prod_house.push(rec(
                &format!("saas-{i}"),
                &format!("2026-05-{:02}T00:00:00Z", i),
                vec![pair.0, pair.1],
            ));
        }
        assert!(
            unique_pairs.len() >= 10,
            "expected >= 10 distinct product pairs across 12 projects, got {}",
            unique_pairs.len()
        );
        assert_eq!(unique_pairs.len(), 12);

        // Confirm open-foundry pairings match real families in assets/foundry-fonts.json.
        let repo_root = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(|p| p.parent())
            .expect("repo root");
        let foundry = crate::font_catalog::foundry(Some(repo_root));
        assert!(
            !foundry.is_empty(),
            "expected foundry-fonts.json to load from repo root"
        );
        let foundry_names: HashSet<String> = foundry
            .iter()
            .map(|f| f.family.to_ascii_lowercase())
            .collect();
        let foundry_backed_product = PRODUCT_PAIRS
            .iter()
            .filter(|(d, _)| foundry_names.contains(&d.to_ascii_lowercase()))
            .count();
        assert!(
            foundry_backed_product >= 12,
            "expected >= 12 open-foundry display families in PRODUCT_PAIRS, got {foundry_backed_product}"
        );
    }
}
