//! The direction lock (the original's directionLock, lockCall and lockNeeded): past a rough first
//! pass (over 30 layers), a briefed video locks its direction before anything else, a story spine
//! and a style bible the person approved, or a waiver with a reason. The step's call is drafted from
//! what is saved (the spec, the deck's cards, the picked treatment) so the agent fills in names and
//! times. Not ported: the font of a sketch picked in the app (the native app keeps no sketch font).

use std::sync::LazyLock;

use kino_schema::Document;
use kino_store::AgentState;
use regex_lite::Regex;
use serde_json::{Map, Value, json};

use crate::brief_save::{brief_call, has_brief, truthy};

/// Past this many layers a video is more than a rough first pass.
pub(crate) const ROUGH_LAYERS: usize = 30;
const IDEA_SPINE: [&str; 6] = ["hook", "problem", "turn", "signature", "payoff", "end"];
const APPROVING: &str = "<their words approving it>";

/// The faces each kind of edit offers (engine/typeKinds.js KIND_FACES): what the kind is, and its
/// two pairs as (display, caption) families.
struct KindFaces {
    about: &'static str,
    pairs: [(&'static str, &'static str); 2],
}

fn kind_faces(kind: &str) -> Option<KindFaces> {
    Some(match kind {
        "music" => KindFaces {
            about: "a hard music edit (cut on the beat, AMV, hype)",
            pairs: [
                ("Big Shoulders", "Bricolage Grotesque"),
                ("Anybody", "Schibsted Grotesk"),
            ],
        },
        "lyric" => KindFaces {
            about: "a lyric or kinetic type video",
            pairs: [("Bodoni Moda", "Syne"), ("Young Serif", "Familjen Grotesk")],
        },
        "captions" => KindFaces {
            about: "spoken-word captions (podcast, talk, interview)",
            pairs: [
                ("Syne", "Bricolage Grotesque"),
                ("Gloock", "Schibsted Grotesk"),
            ],
        },
        "product" => KindFaces {
            about: "a product, car or app spot, or a trailer",
            pairs: [("Unbounded", "Instrument Sans"), ("Syne", "Hanken Grotesk")],
        },
        _ => return None,
    })
}

/// The kind of edit words describe (typeKinds.js editKind), tried in the original's order.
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

/// The brief's own words, joined (typeKinds.js briefWords).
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

/// The first value that is not missing (JavaScript's `a ?? b`).
fn first_set<'a>(values: &[&'a Value]) -> &'a Value {
    values
        .iter()
        .find(|value| !value.is_null())
        .copied()
        .unwrap_or(&Value::Null)
}

/// "missing" (no spine, fonts, or idea and signature when the idea rule holds), "unapproved", or
/// "locked" (the person's quote, or a waiver with a reason).
pub(crate) fn direction_lock(spec: &Value, brief: &Value) -> &'static str {
    if !non_empty_list(&spec["spine"]) || !non_empty_map(&spec["fonts"]) {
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
pub(crate) fn lock_call(state: &AgentState, subject: bool, approve: bool) -> Value {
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
    let kind_type = saved["type"]
        .as_str()
        .map(String::from)
        .or_else(|| crate::treatments::picked_type(brief.get("treatments")));
    let kind = if kind_type.is_none() {
        edit_kind(&brief_words(brief)).and_then(kind_faces)
    } else {
        None
    };
    let family = kind_type.map_or("<font>".to_string(), |t| format!("<font for: {t}>"));
    let offer = |caption: bool| match &kind {
        Some(kind) => format!(
            "<font: the face your references show; else for {}: {}>",
            kind.about,
            kind.pairs
                .iter()
                .map(|(display, cap)| if caption { *cap } else { *display })
                .collect::<Vec<_>>()
                .join(" or ")
        ),
        None => family.clone(),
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
pub(crate) fn lock_left(state: &AgentState) -> Vec<&'static str> {
    let empty = Value::Null;
    let brief = state.brief.as_ref().unwrap_or(&empty);
    let style = &brief["style"];
    let mut left = Vec::new();
    if direction_lock(style, brief) == "missing" {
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
        if !non_empty_map(&style["fonts"]) {
            left.push("fonts");
        }
    }
    left.push("approval or waiver");
    left
}

/// The lock step and its call when the video is past a rough first pass and its direction is not
/// locked, else None.
pub(crate) fn lock_needed(
    state: &AgentState,
    doc: Option<&Document>,
    layers: usize,
) -> Option<(String, Value)> {
    let brief = state.brief.as_ref()?;
    if !has_brief(Some(brief)) || layers <= ROUGH_LAYERS {
        return None;
    }
    let style = &brief["style"];
    let lock = direction_lock(style, brief);
    if lock == "locked" {
        return None;
    }
    let subject = doc.is_some_and(|doc| crate::order::is_subject_edit(state, doc));
    if lock == "unapproved" {
        return Some((
            "play spine + style bible back; save their approval (no one watching: style {waived:\"<why>\"} instead)".into(),
            lock_call(state, subject, true),
        ));
    }
    let no_idea = !truthy(first_set(&[
        &style["idea"],
        &brief["fields"]["idea"]["text"],
        &brief["treatments"]["picked"],
    ]));
    let only_idea = no_idea || (non_empty_list(&style["spine"]) && non_empty_map(&style["fonts"]));
    let what = if only_idea {
        "idea + signature"
    } else if non_empty_list(&style["spine"]) {
        "style bible"
    } else {
        "spine + style bible"
    };
    Some((
        format!("lock direction: {what} ({layers} layers built)"),
        lock_call(state, subject, false),
    ))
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
}
