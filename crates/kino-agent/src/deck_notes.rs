//! notes {action:"deck"}: read the project's hand, deal again (reroll) or swap a card. A port of
//! `notesDeck` and `deckFor` (backend/agent/service-deck.mjs), the answers of
//! backend/agent/deck.mjs (cardWhy, cardCall, cardText, deckText, deckData, deckRequest, dealDue,
//! newDeal) and engine/deck.js deckLine, swapProblem, applySwap and materialWords.
//!
//! The deal is deck_variant.rs deal_deck. The stored deck (agent state `deck`) keeps the shape the
//! original saves: {seed, reroll, cards:[{tag, group, why}], setPiece, swaps:[{out, in, why, at}],
//! basis, material, awayFrom, dealtAt, used, media, story, facts?}, so check (deck_unused), the
//! direction lock, the recent-decks index and variants {vary:"deck"} read it as they read the
//! original's. The deal reads the labeled references ("seen" cards, deckEvidence refs), the files
//! with a face, the lines saved transcripts hold and subjects the agent marked, and the moves the
//! brief's stored ask names (deck.mjs askedMoves: the set piece, the deck answer and status list
//! them).

use std::collections::HashSet;

use kino_blocks::scene::moves::fields::{SHEETS, Sheet};
use kino_quality::StyleContext;
use kino_quality::techniques::{PLAIN_TAGS, technique_of};
use serde_json::{Value, json};

use crate::AgentService;
use crate::deck_variant::{
    DealInputs, Evidence, FootageFacts, Material, RECENT_PROJECTS, asked_moves, card_names,
    deal_deck, label_evidence, material_of, media_keys, recent_tags, shares_material, story_of,
};
use crate::types::{AgentError, ToolResponse};

const SWAP_LIMIT: usize = 2;
const DECK_GROUPS: [&str; 4] = ["transition", "camera", "type", "texture"];
const DECK_KEYS: [&str; 6] = ["action", "project", "reroll", "swap", "why", "next"];

/// What a made card is in a line, and the ready call it names (engine/deck.js MADE_CARDS).
struct MadeText {
    name: &'static str,
    kind: &'static str,
    line: &'static str,
    call: &'static str,
}

const MADE_TEXT: [MadeText; 10] = [
    MadeText {
        name: "cut_out",
        kind: "op",
        line: "the subject cut out of a clip: an outline, a silhouette, words behind it",
        call: r#"{op:"cut_out", layer:"<clip>", output:"outline"}"#,
    },
    MadeText {
        name: "keep_line",
        kind: "op",
        line: "one line a clip says, heard under the song",
        call: r#"{op:"keep_line", layer:"<clip>", line:"<its words>", duck:"<song>"}"#,
    },
    MadeText {
        name: "rim-light",
        kind: "effect",
        line: "light along the subject's edge",
        call: r#"{op:"add_animation", layer:"<clip>", effect:"rim-light"}"#,
    },
    MadeText {
        name: "backdrop-flash",
        kind: "move",
        line: "the subject stays, the picture behind it flashes",
        call: r#"{op:"move", name:"backdrop-flash", layer:"<clip>", at:<s>}"#,
    },
    MadeText {
        name: "edge-lines",
        kind: "effect",
        line: "the footage drawn as line art",
        call: r#"{op:"add_animation", layer:"<clip>", effect:"edge-lines"}"#,
    },
    MadeText {
        name: "split-fields",
        kind: "move",
        line: "the frame split into two color fields for a beat",
        call: r#"{op:"move", name:"split-fields", layer:"<clip>", at:<s>}"#,
    },
    MadeText {
        name: "overexpose",
        kind: "move",
        line: "the picture burns out to white and back",
        call: r#"{op:"move", name:"overexpose", layer:"<clip>", at:<s>}"#,
    },
    MadeText {
        name: "smear",
        kind: "move",
        line: "the picture smears into the next shot",
        call: r#"{op:"move", name:"smear", layer:"<clip>", at:<s>}"#,
    },
    MadeText {
        name: "shatter",
        kind: "move",
        line: "the picture breaks into shards",
        call: r#"{op:"move", name:"shatter", layer:"<clip>", at:<s>}"#,
    },
    MadeText {
        name: "scene-background",
        kind: "finish",
        line: "a finish over the whole frame: grain, lifted blacks, halation, bars",
        call: r#"{op:"update_scene", properties:{finish:true}}"#,
    },
];

fn made_of(name: &str) -> Option<&'static MadeText> {
    MADE_TEXT.iter().find(|card| card.name == name)
}

/// A made card's line (engine/deck.js madeCardOf(name).line), or None for another card.
pub(crate) fn made_line(name: &str) -> Option<&'static str> {
    made_of(name).map(|card| card.line)
}

/// The moves a deck may hold (deck.mjs loadMoves: deal !== false).
pub(crate) fn dealt_move(name: &str) -> Option<&'static Sheet> {
    SHEETS.iter().find(|sheet| sheet.deal && sheet.name == name)
}

fn str_of<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or("")
}

fn swaps_of(deck: &Value) -> usize {
    deck.get("swaps")
        .and_then(Value::as_array)
        .map_or(0, Vec::len)
}

fn cards_of(deck: &Value) -> Vec<&Value> {
    deck.get("cards")
        .and_then(Value::as_array)
        .map(|list| list.iter().collect())
        .unwrap_or_default()
}

/// The hand in one line: "deck (seed 4821): dissolve, drift, type-words, set piece: zoom-through;
/// swaps left 2" (engine/deck.js deckLine).
pub(crate) fn deck_line(deck: &Value) -> String {
    let left = SWAP_LIMIT as i64 - swaps_of(deck) as i64;
    let cards: Vec<&str> = cards_of(deck)
        .iter()
        .map(|card| str_of(card, "tag"))
        .collect();
    let piece = match deck.get("setPiece").filter(|piece| piece.is_object()) {
        Some(piece) => format!(
            ", {}: {}",
            if str_of(piece, "why") == "signature" {
                "signature"
            } else {
                "set piece"
            },
            str_of(piece, "name")
        ),
        None => String::new(),
    };
    let seed = deck
        .get("seed")
        .map_or("undefined".to_string(), Value::to_string);
    format!(
        "deck (seed {seed}): {}{piece}; swaps left {left}",
        cards.join(", ")
    )
}

fn number_text(value: Option<&Value>) -> String {
    value.map_or("undefined".to_string(), Value::to_string)
}

/// Why a card was dealt, in a few words (deck.mjs cardWhy).
fn card_why(card: &Value, deck: &Value) -> String {
    let facts = deck.get("facts").cloned().unwrap_or(Value::Null);
    let why = str_of(card, "why");
    let fact = str_of(card, "fact");
    match why {
        "seen" => {
            let refs = card.get("refs").and_then(Value::as_f64).unwrap_or(0.0);
            let labeled = facts
                .get("labeledRefs")
                .and_then(Value::as_f64)
                .unwrap_or(0.0);
            format!(
                "seen in {} of your {} references",
                number_text(card.get("refs")),
                json!(refs.max(labeled))
            )
        }
        "fact" if fact == "lines" => {
            format!("your clips say {} lines", number_text(facts.get("lines")))
        }
        "fact" if fact == "subject" => {
            let clips = facts.get("subjectClips");
            let word = if clips.and_then(Value::as_f64) == Some(1.0) {
                "clip"
            } else {
                "clips"
            };
            format!("a face or marked subject in {} {word}", number_text(clips))
        }
        "spec" => "your style spec".to_string(),
        "signature" => "the picked idea's signature".to_string(),
        "swap" => "swapped in".to_string(),
        _ => String::new(),
    }
}

/// The ready call for a card: a made card's own op, a move's library entry, else the technique
/// search (deck.mjs cardCall). A made card's call names the project's own clip, line and song
/// where the deal found them (`slots`, the deck's facts.slots).
pub(crate) fn card_call(name: &str, slots: Option<&Value>) -> String {
    if let Some(made) = made_of(name) {
        let slot = |key: &str| {
            slots
                .and_then(|slots| slots.get(key))
                .and_then(Value::as_str)
                .map(|text| format!("\"{}\"", text.replace('"', "'")))
        };
        let mut call = made.call.to_string();
        if name == "keep_line" {
            if let Some(clip) = slot("lineClip") {
                call = call.replacen("\"<clip>\"", &clip, 1);
            }
            if let Some(line) = slot("line") {
                call = call.replacen("\"<its words>\"", &line, 1);
            }
        }
        if let Some(song) = slot("song") {
            call = call.replacen("\"<song>\"", &song, 1);
        }
        if let Some(clip) = slot("clip") {
            call = call.replacen("\"<clip>\"", &clip, 1);
        }
        return format!("edit {{ops:[{call}]}}");
    }
    if dealt_move(name).is_some() {
        return format!("library {{topic:\"moves\", name:\"{name}\"}}");
    }
    format!(
        "library {{topic:\"search\", search:\"{}\"}}",
        name.replace('-', " ")
    )
}

/// One card in a line (deck.mjs cardText). `card` is a hand card, or None for the set piece.
fn card_text(name: &str, card: Option<&Value>, deck: &Value) -> String {
    let why = card.map(|card| card_why(card, deck)).unwrap_or_default();
    let tail = if why.is_empty() {
        String::new()
    } else {
        format!(" · {why}")
    };
    if let Some(entry) = technique_of(name) {
        return format!(
            "- {name} ({}): {}; fits {}{tail}",
            entry.group, entry.line, entry.fits
        );
    }
    if let Some(made) = made_of(name) {
        return format!(
            "- {name} (made, {}): {}; {}{tail}",
            made.kind,
            made.line,
            card_call(name, deck.get("facts").and_then(|facts| facts.get("slots")))
        );
    }
    let fits = dealt_move(name).map_or("a move", |sheet| sheet.fits.as_str());
    let piece = deck
        .get("setPiece")
        .filter(|piece| str_of(piece, "name") == name);
    let word = piece
        .map(|piece| str_of(piece, "word"))
        .filter(|word| !word.is_empty())
        .map_or(String::new(), |word| format!(" · your words: \"{word}\""));
    format!("- {name} (set piece, move {{name:\"{name}\"}}): {fits}{word}")
}

/// The answer of notes {action:"deck"}: the hand, each card in a line, and how to change it
/// (deck.mjs deckText).
pub(crate) fn deck_text(deck: &Value, said: &str) -> String {
    let left = SWAP_LIMIT.saturating_sub(swaps_of(deck));
    let cards = cards_of(deck);
    let spec: Vec<&str> = cards
        .iter()
        .filter(|card| str_of(card, "why") == "spec")
        .map(|card| str_of(card, "tag"))
        .collect();
    let away = deck
        .get("awayFrom")
        .and_then(Value::as_array)
        .map_or(0, Vec::len);
    let steer: Vec<String> = [
        (!spec.is_empty()).then(|| format!("spec: {}", spec.join(", "))),
        (away > 0).then(|| {
            format!(
                "away from {away} recent {}",
                if away == 1 { "project" } else { "projects" }
            )
        }),
    ]
    .into_iter()
    .flatten()
    .collect();
    let material = deck
        .get("material")
        .and_then(Value::as_str)
        .unwrap_or("no material yet");
    let steer = if steer.is_empty() {
        String::new()
    } else {
        format!(" · {}", steer.join(" · "))
    };
    let mut lines = vec![
        said.to_string(),
        deck_line(deck),
        format!("for: {material}{steer}"),
    ];
    lines.extend(
        cards
            .iter()
            .map(|card| card_text(str_of(card, "tag"), Some(card), deck)),
    );
    if let Some(piece) = deck.get("setPiece").filter(|piece| piece.is_object()) {
        lines.push(card_text(str_of(piece, "name"), None, deck));
    }
    // Every move the ask's words name, dealt or not.
    if let Some(asked) = deck.get("asked").and_then(Value::as_array) {
        lines.push(ask_line(asked));
    }
    for swap in deck
        .get("swaps")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        lines.push(format!(
            "swapped: {} → {} ({})",
            str_of(swap, "out"),
            str_of(swap, "in"),
            str_of(swap, "why")
        ));
    }
    let swaps = if left > 0 {
        format!("swap {{out, in, why}} ({left} left)")
    } else {
        "No swaps left".to_string()
    };
    lines.push(format!(
        "Build each card where it fits (deck_unused warns under half). {swaps}; reroll:true deals again."
    ));
    lines
        .into_iter()
        .filter(|line| !line.is_empty())
        .collect::<Vec<_>>()
        .join("\n")
}

/// The facts of a deck answer, for programs (deck.mjs deckData).
pub(crate) fn deck_data(deck: &Value) -> Value {
    let mut rest = deck.clone();
    if let Some(map) = rest.as_object_mut() {
        for key in ["basis", "media", "story"] {
            map.remove(key);
        }
    }
    json!({ "deck": rest, "line": deck_line(deck) })
}

/// What notes {action:"deck"} asks: reroll, and the swap as sent.
#[derive(Debug, PartialEq)]
pub(crate) struct DeckRequest {
    pub reroll: bool,
    pub swap: Option<Value>,
}

/// Checks notes {action:"deck"} input (deck.mjs deckRequest).
pub(crate) fn deck_request(input: &Value) -> Result<DeckRequest, String> {
    let empty = serde_json::Map::new();
    let map = input.as_object().unwrap_or(&empty);
    let unknown: Vec<&str> = map
        .keys()
        .map(String::as_str)
        .filter(|key| !DECK_KEYS.contains(key))
        .collect();
    if !unknown.is_empty() {
        return Err(format!(
            "deck takes reroll or swap, not {}.",
            unknown.join(", ")
        ));
    }
    let reroll = map.get("reroll");
    if reroll.is_some_and(|value| value != &Value::Bool(true)) {
        return Err("reroll is true: deal a new hand.".to_string());
    }
    let swap = map.get("swap").cloned();
    if reroll.is_some() && swap.is_some() {
        return Err("Send reroll or swap, not both.".to_string());
    }
    Ok(DeckRequest {
        reroll: reroll.is_some(),
        swap,
    })
}

// JSON.stringify of a value as the original prints it in a message.
fn shown(value: Option<&Value>) -> String {
    value.map_or("undefined".to_string(), Value::to_string)
}

/// The problem with a swap {out, in, why}, or None (engine/deck.js swapProblem).
pub(crate) fn swap_problem(deck: &Value, swap: &Value, avoids: &[String]) -> Option<String> {
    let Some(map) = swap.as_object() else {
        return Some(
            r#"swap is {out:"<card>", in:"<technique or move>", why:"<reason>"}."#.to_string(),
        );
    };
    let extra: Vec<&str> = map
        .keys()
        .map(String::as_str)
        .filter(|key| !["out", "in", "why"].contains(key))
        .collect();
    if !extra.is_empty() {
        return Some(format!(
            "swap takes out, in and why, not {}.",
            extra.join(", ")
        ));
    }
    let names = card_names(deck);
    if swaps_of(deck) >= SWAP_LIMIT {
        return Some(format!(
            "This deal has used its {SWAP_LIMIT} swaps. Build with the hand, or deal again: notes {{action:\"deck\", reroll:true}}."
        ));
    }
    let why = map.get("why").and_then(Value::as_str).map(str::trim);
    if why.is_none_or(|why| why.chars().count() < 3 || why.chars().count() > 120) {
        return Some(
            "swap needs why: 3 to 120 characters on why this card does not fit the video (it is kept with the deck)."
                .to_string(),
        );
    }
    let out = map.get("out");
    if !out
        .and_then(Value::as_str)
        .is_some_and(|out| names.iter().any(|name| name == out))
    {
        return Some(format!(
            "{} is not in the hand; the cards are {}.",
            shown(out),
            names.join(", ")
        ));
    }
    let incoming = match map.get("in") {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(text)) => text.clone(),
        Some(other) => other.to_string(),
    };
    let is_move = dealt_move(&incoming).is_some();
    if !is_move {
        let Some(entry) = technique_of(&incoming) else {
            return Some(format!(
                "{} is not a technique or a move; library {{topic:\"techniques\"}} lists them.",
                shown(map.get("in"))
            ));
        };
        let plain = PLAIN_TAGS.contains(&incoming.as_str()) || entry.group == "rhythm";
        if !entry.detect || plain {
            let reason = if plain {
                "it is a plain default or a rhythm, not a designed choice"
            } else {
                "check cannot find it in a document yet"
            };
            return Some(format!("{incoming} cannot be a card: {reason}."));
        }
    }
    let incoming = incoming.as_str();
    if names.iter().any(|name| name == incoming) {
        return Some(format!("{incoming} is already in the hand."));
    }
    // One set piece a hand: a move comes in for the set piece only.
    if let Some(piece) = deck.get("setPiece").filter(|piece| piece.is_object())
        && is_move
        && out.and_then(Value::as_str) != Some(str_of(piece, "name"))
    {
        let name = str_of(piece, "name");
        return Some(format!(
            "The hand's set piece is {name}; a move swaps it out (out:\"{name}\")."
        ));
    }
    if avoids.iter().any(|avoid| avoid == incoming) {
        return Some(format!("The style spec avoids {incoming}."));
    }
    None
}

fn group_rank(card: &Value) -> i64 {
    let group = str_of(card, "group");
    if group == "made" {
        return DECK_GROUPS.len() as i64;
    }
    DECK_GROUPS
        .iter()
        .position(|g| *g == group)
        .map_or(-1, |at| at as i64)
}

/// The deck after a checked swap: the card replaced in place, the swap logged (engine/deck.js
/// applySwap).
pub(crate) fn apply_swap(deck: &Value, swap: &Value, at: &str) -> Value {
    let out = str_of(swap, "out").to_string();
    let incoming = str_of(swap, "in").to_string();
    let mut next = deck.clone();
    let mut swaps = deck
        .get("swaps")
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default();
    swaps.push(json!({ "out": out, "in": incoming, "why": str_of(swap, "why").trim(), "at": at }));
    next["swaps"] = json!(swaps);
    let mut cards: Vec<Value> = cards_of(deck).into_iter().cloned().collect();
    let as_move = dealt_move(&incoming)
        .map(|sheet| json!({ "kind": "move", "name": sheet.name, "tags": sheet.tags }));
    let group = technique_of(&incoming).map_or("", |entry| entry.group);
    let piece_name = deck
        .get("setPiece")
        .filter(|piece| piece.is_object())
        .map(|piece| str_of(piece, "name"));
    if piece_name == Some(out.as_str()) {
        match as_move {
            Some(piece) => next["setPiece"] = piece,
            None if group == "set-piece" => {
                next["setPiece"] =
                    json!({ "kind": "technique", "name": incoming, "tags": [incoming] });
            }
            // A technique in place of the set piece is a card of its own group.
            None => {
                next["setPiece"] = Value::Null;
                cards.push(json!({ "tag": incoming, "group": group, "why": "swap" }));
            }
        }
        next["cards"] = json!(cards);
        return next;
    }
    if let Some(index) = cards.iter().position(|card| str_of(card, "tag") == out) {
        match as_move {
            Some(piece) => {
                cards.remove(index);
                next["setPiece"] = piece;
            }
            None => cards[index] = json!({ "tag": incoming, "group": group, "why": "swap" }),
        }
    }
    // Made cards stay last (their group is not one of DECK_GROUPS).
    cards.sort_by_key(group_rank);
    next["cards"] = json!(cards);
    next
}

/// The material in a few words: "video, text, sound" (engine/deck.js materialWords).
pub(crate) fn material_words(material: &Material) -> String {
    if !material.known {
        return "no material yet".to_string();
    }
    let words: Vec<&str> = [
        if material.video {
            "video"
        } else if material.pictures {
            "pictures"
        } else {
            ""
        },
        if material.device { "phone" } else { "" },
        if material.text { "text" } else { "" },
        if material.sound { "sound" } else { "" },
    ]
    .into_iter()
    .filter(|word| !word.is_empty())
    .collect();
    if words.is_empty() {
        "shapes only".to_string()
    } else {
        words.join(", ")
    }
}

/// True when the saved deck should be dealt again by itself: the material or the spec changed,
/// and no card was swapped or used yet. A deck the person picked or compose cut with (lockedBy)
/// stays (deck.mjs dealDue and deckTouched). `holds` names the made cards the document holds.
pub(crate) fn deal_due(deck: Option<&Value>, basis: &str, holds: &[String]) -> bool {
    let Some(deck) = deck else {
        return true;
    };
    let used: Vec<&str> = deck
        .get("used")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .collect();
    let touched = card_names(deck)
        .iter()
        .any(|name| used.contains(&name.as_str()) || holds.contains(name));
    deck.get("basis").and_then(Value::as_str) != Some(basis)
        && deck.get("lockedBy").is_none_or(|by| {
            by.is_null() || by == &json!(false) || by == &json!("") || by == &json!(0)
        })
        && swaps_of(deck) == 0
        && !touched
}

/// What a deal reads besides the reroll: the brief's style, the material, and the words kept with
/// the saved deck.
struct Reading {
    style: Option<StyleContext>,
    material: Material,
    basis: String,
    media: Vec<String>,
    story: String,
    /// The project's own names for made-card calls ([`deck_evidence`]), kept as the deck's
    /// facts.slots.
    slots: Option<Value>,
    /// What the labeled references show, and how many references are labeled.
    evidence: Vec<Evidence>,
    labeled_refs: usize,
    /// The moves the brief's stored ask names ([`asked_moves`]).
    asked: Vec<Value>,
}

fn reading(document: &Value, state: &kino_store::AgentState, found: DeckEvidence) -> Reading {
    let brief = crate::brief::load_brief(state);
    let style = brief
        .style
        .as_ref()
        .and_then(crate::check_facts::style_context);
    let made_from = brief.fields.get("made_from").map_or(String::new(), |line| {
        format!("{} {}", line.text, line.quote.as_deref().unwrap_or(""))
            .trim()
            .to_string()
    });
    let material = material_of(document, &made_from, &found.facts);
    let message = brief
        .fields
        .get("message")
        .map_or(String::new(), |line| line.text.clone());
    // A new signature (moments or signatures saved) deals again around it.
    let signature = style.as_ref().and_then(|style| {
        style
            .moments
            .first()
            .map(|moment| moment.tag.clone())
            .or_else(|| (!style.signatures.is_empty()).then(|| "set piece".to_string()))
    });
    let list = |pick: fn(&StyleContext) -> &Vec<String>| {
        style.as_ref().map(|s| pick(s).clone()).unwrap_or_default()
    };
    let mut basis = json!({
        "kinds": format!("{material:?}"),
        "backed": list(|s| &s.backed),
        "guessed": list(|s| &s.guessed),
        "avoids": list(|s| &s.avoids),
        "signature": signature,
    });
    // New labels deal again by themselves.
    if !found.evidence.is_empty() {
        let seen: Vec<String> = found
            .evidence
            .iter()
            .map(|entry| format!("{}:{}", entry.name, entry.refs.len()))
            .collect();
        basis["seen"] = json!(seen);
    }
    // The moves the person's own words name (their stored ask against each move's about and fits).
    let asks: Vec<String> = brief.asks.iter().map(|ask| ask.text.clone()).collect();
    let asked = asked_moves(&asks);
    if !asked.is_empty() {
        let names: Vec<&Value> = asked.iter().map(|entry| &entry["name"]).collect();
        basis["asked"] = json!(names);
    }
    Reading {
        asked,
        style,
        basis: basis.to_string(),
        media: media_keys(document),
        story: story_of(&message),
        material,
        slots: found.slots,
        evidence: found.evidence,
        labeled_refs: found.labeled_refs,
    }
}

/// A new deal, as it is saved (deck.mjs newDeal).
fn new_deal(
    project_id: &str,
    reroll: u32,
    read: &Reading,
    recent: &[kino_store::RecentDeckEntry],
    now: &str,
) -> Value {
    let inputs = DealInputs {
        style: read.style.as_ref(),
        material: &read.material,
        recent: recent_tags(recent, &read.media, &read.story),
        evidence: &read.evidence,
        asked: &read.asked,
    };
    let mut deck = deal_deck(project_id, reroll, &inputs);
    let away: Vec<&str> = recent
        .iter()
        .filter(|entry| !shares_material(entry, &read.media, &read.story))
        .map(|entry| entry.project_id.as_str())
        .collect();
    deck["swaps"] = json!([]);
    deck["basis"] = json!(read.basis);
    if !read.asked.is_empty() {
        deck["asked"] = json!(read.asked);
    }
    deck["material"] = json!(material_words(&read.material));
    deck["awayFrom"] = json!(away);
    deck["dealtAt"] = json!(now);
    deck["used"] = json!([]);
    deck["media"] = json!(read.media);
    deck["story"] = json!(read.story);
    // The facts and labels the deal read, for each card's why; absent when none.
    let material = &read.material;
    let refs: HashSet<&str> = read
        .evidence
        .iter()
        .flat_map(|entry| entry.refs.iter().map(String::as_str))
        .collect();
    let seen_refs = refs.len().max(read.labeled_refs);
    let mut facts = serde_json::Map::new();
    for (key, count) in [
        ("lines", material.lines),
        ("subjectClips", material.subject_clips),
        ("dark", material.dark),
        ("labeledRefs", seen_refs),
    ] {
        if count > 0 {
            facts.insert(key.into(), json!(count));
        }
    }
    if !facts.is_empty() {
        if let Some(slots) = &read.slots {
            facts.insert("slots".into(), slots.clone());
        }
        deck["facts"] = Value::Object(facts);
    }
    deck
}

/// The deal of a picked deck variant (variants {vary:"deck"}, pick_variant), or None.
fn picked_deck(document: &kino_schema::Document) -> Option<Value> {
    document.scenes.iter().find_map(|scene| {
        let variant = scene.variant.as_ref()?;
        (variant.picked == Some(true) && variant.vary == "deck")
            .then(|| variant.deck.clone())
            .flatten()
            .filter(|deck| !deck.is_null())
    })
}

/// Whether the saved deck stays or a new one is dealt (service-deck.mjs deckFor): the reading,
/// the picked deck variant's reroll, whether it is adopted, and whether the saved deck stays when
/// no reroll is asked.
struct DealPlan {
    read: Reading,
    picked_reroll: Option<u64>,
    adopt: bool,
    stays: bool,
}

/// Whether a people scan kept beside a media file found a face (`.people-v1` samples with
/// faces; the original's peopleCache.saved). Never a new scan.
pub(crate) fn has_saved_face(svc: &AgentService, src: &str) -> bool {
    let Some(id) = kino_store::parse_media_source(src)
        .map(|source| source.id)
        .filter(|id| kino_store::is_valid_media_id(id))
    else {
        return false;
    };
    let mut path = svc.media().media_path(&id).into_os_string();
    path.push(".people-v1");
    let saved = std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok());
    saved
        .as_ref()
        .and_then(|saved| saved.get("samples"))
        .and_then(Value::as_array)
        .is_some_and(|samples| {
            samples.iter().any(|sample| {
                sample
                    .get("faces")
                    .and_then(Value::as_array)
                    .is_some_and(|faces| !faces.is_empty())
            })
        })
}

/// The lines a video file says (clipLines), from its saved transcript only: none for a song, a
/// file with no transcript yet or one with no line (service-look-clips.mjs savedLinesOf).
pub(crate) fn saved_lines_of(
    svc: &AgentService,
    doc: &kino_schema::Document,
    brief: Option<&Value>,
    src: &str,
) -> Vec<kino_audio_plan::speech::ClipLine> {
    let Some(id) = kino_store::parse_media_source(src)
        .map(|source| source.id)
        .filter(|id| kino_store::is_valid_media_id(id))
    else {
        return Vec::new();
    };
    let file = svc.media().media_path(&id);
    if !file.is_file() || crate::timeline_ops::music_beats(&file).is_some() {
        return Vec::new();
    }
    // A transcript heard before the brief's names changed still says what the clip says.
    crate::transcripts::saved(&file, doc, brief, src, true)
        .map(|transcript| kino_audio_plan::speech::clip_lines(&transcript, usize::MAX))
        .unwrap_or_default()
}

/// The first whole line a layer plays at speed 1, in scene order, with the layer that plays it
/// (service-look-clips.mjs sceneLines, the first one not slowed and not cut short with "…").
fn first_played_line<'a>(
    scene: &'a kino_schema::Scene,
    lines_of: &mut dyn FnMut(&str) -> Vec<kino_audio_plan::speech::ClipLine>,
) -> Option<(&'a kino_schema::Layer, String)> {
    let mut best: Option<(f64, &kino_schema::Layer, String)> = None;
    for layer in &scene.layers {
        let sound = matches!(
            layer.layer_type,
            kino_schema::LayerType::Video | kino_schema::LayerType::Audio
        );
        if !sound || layer.src.is_empty() || !kino_audio_plan::common::layer_enabled(layer) {
            continue;
        }
        let lines = lines_of(&layer.src);
        if lines.is_empty() || kino_anim::playback::is_remapped(layer) {
            continue;
        }
        let Some(range) = kino_anim::playback::media_playback_range(layer, scene.duration) else {
            continue;
        };
        let plays = (range.offset, range.offset + range.duration);
        for line in lines {
            let whole = line.start >= plays.0 - 1e-6 && line.end <= plays.1 + 1e-6;
            if !whole || line.text.ends_with('…') {
                continue;
            }
            let from = ((range.start + line.start - range.offset) * 100.0).floor() / 100.0;
            if best.as_ref().is_none_or(|(at, _, _)| from < *at) {
                best = Some((from, layer, line.text));
            }
        }
    }
    best.map(|(_, layer, text)| (layer, text))
}

/// What the deal reads beyond the document (service-deck.mjs deckEvidence).
pub(crate) struct DeckEvidence {
    /// The footage facts kino saved: files with a face in `.people-v1`, lines in saved
    /// transcripts. Never a new decode or whisper.
    pub facts: FootageFacts,
    /// What the project's labeled references show.
    pub evidence: Vec<Evidence>,
    /// How many saved references are labeled ("seen in 1 of your 3 references").
    pub labeled_refs: usize,
    /// The project's own names a made card's call is filled with: `clip`, the first clip with a
    /// face kino found or a subject the agent marked; `lineClip` and `line`, a whole line a layer
    /// plays at speed 1; `song`, the scene's music layer. Empty slots are left out.
    pub slots: Option<Value>,
}

/// The footage facts, labeled references and call slots of a project (service-deck.mjs
/// deckEvidence), from saved files and the agent state only.
pub(crate) fn deck_evidence(
    svc: &AgentService,
    doc: &kino_schema::Document,
    doc_value: &Value,
    state: &kino_store::AgentState,
) -> DeckEvidence {
    let saved = crate::references::saved_refs(state);
    let refs: Vec<(String, Vec<crate::references::SeenLabel>)> = saved
        .saved
        .iter()
        .filter_map(|id| {
            let seen = saved.seen.get(id).filter(|labels| !labels.is_empty())?;
            Some((id.clone(), seen.clone()))
        })
        .collect();
    let (facts, slots) = crate::check_facts::video_scene(doc)
        .map(|scene| footage_evidence(svc, (doc, doc_value), state.brief.as_ref(), scene))
        .unwrap_or_default();
    DeckEvidence {
        facts,
        evidence: label_evidence(&refs),
        labeled_refs: refs.len(),
        slots,
    }
}

fn footage_evidence(
    svc: &AgentService,
    (doc, doc_value): (&kino_schema::Document, &Value),
    brief: Option<&Value>,
    scene: &kino_schema::Scene,
) -> (FootageFacts, Option<Value>) {
    let clips: Vec<&kino_schema::Layer> = scene
        .layers
        .iter()
        .filter(|layer| {
            layer.layer_type == kino_schema::LayerType::Video
                && !layer.src.is_empty()
                && kino_audio_plan::common::layer_enabled(layer)
        })
        .collect();
    let mut srcs: Vec<&str> = Vec::new();
    for layer in &clips {
        if !srcs.contains(&layer.src.as_str()) {
            srcs.push(&layer.src);
        }
    }
    // One at speed 1 first, as keep_line needs it.
    let layer_of = |src: &str| {
        let own: Vec<&&kino_schema::Layer> =
            clips.iter().filter(|layer| layer.src == src).collect();
        own.iter()
            .find(|layer| !kino_anim::playback::is_remapped(layer))
            .or(own.first())
            .map(|layer| layer.name.clone())
    };
    let mut slots = serde_json::Map::new();
    let mut facts = FootageFacts::default();
    // Each file's saved lines, read once in this call.
    let mut kept: std::collections::HashMap<String, Vec<kino_audio_plan::speech::ClipLine>> =
        std::collections::HashMap::new();
    let mut lines_of = |src: &str| {
        kept.entry(src.to_string())
            .or_insert_with(|| saved_lines_of(svc, doc, brief, src))
            .clone()
    };
    for src in &srcs {
        if has_saved_face(svc, src) {
            facts.face_clips += 1;
            if !slots.contains_key("clip")
                && let Some(name) = layer_of(src)
            {
                slots.insert("clip".into(), json!(name));
            }
        }
        let heard = lines_of(src);
        facts.lines += heard.len();
        if let Some(first) = heard.first()
            && !slots.contains_key("line")
        {
            slots.insert("lineClip".into(), json!(layer_of(src)));
            slots.insert("line".into(), json!(first.text));
        }
    }
    // Better: a whole line a layer plays at speed 1, so keep_line {line} finds it as sent.
    if facts.lines > 0
        && let Some((layer, text)) = first_played_line(scene, &mut lines_of)
    {
        // A sound layer that is no clip is named by its id, as the original's line names it.
        let clip = clips.iter().find(|clip| clip.id == layer.id);
        let name = clip.map_or(&layer.id, |clip| &clip.name);
        slots.insert("lineClip".into(), json!(name));
        slots.insert("line".into(), json!(text));
    }
    // A clip with a box the agent marked is a subject too (engine/deck.js materialOf).
    if !slots.contains_key("clip") {
        let layers = doc_value["scenes"]
            .as_array()
            .into_iter()
            .flatten()
            .find(|one| one["id"].as_str() == Some(scene.id.as_str()))
            .and_then(|one| one["layers"].as_array());
        let marked = layers.into_iter().flatten().find(|layer| {
            let boxes = &layer["subjectBoxes"];
            clips
                .iter()
                .any(|clip| layer["id"].as_str() == Some(clip.id.as_str()))
                && boxes["src"] == layer["src"]
                && boxes["boxes"]
                    .as_array()
                    .is_some_and(|list| !list.is_empty())
        });
        if let Some(name) = marked.and_then(|layer| layer["name"].as_str()) {
            slots.insert("clip".into(), json!(name));
        }
    }
    let song = scene.layers.iter().find(|layer| {
        !srcs.contains(&layer.src.as_str())
            && kino_audio_plan::common::is_music_layer(layer, scene, None, false)
    });
    if let Some(song) = song {
        slots.insert("song".into(), json!(song.name));
    }
    slots.retain(|_, value| value.as_str().is_some_and(|text| !text.is_empty()));
    (facts, (!slots.is_empty()).then_some(Value::Object(slots)))
}

fn deal_plan(
    svc: &AgentService,
    doc: &kino_schema::Document,
    state: &kino_store::AgentState,
) -> DealPlan {
    let doc_value = serde_json::to_value(doc).unwrap_or_default();
    let found = deck_evidence(svc, doc, &doc_value, state);
    let read = reading(&doc_value, state, found);
    let picked = picked_deck(doc);
    let same = |key: &str| {
        picked.as_ref().map(|deck| deck.get(key))
            == Some(state.deck.as_ref().and_then(|deck| deck.get(key)))
    };
    let adopt = picked.is_some() && !(same("seed") && same("reroll"));
    // Labels or footage facts that arrive after the deal deal again by themselves while no card
    // is used.
    let holds: Vec<String> = doc
        .scenes
        .iter()
        .flat_map(|scene| crate::board_pace::edit_uses(Some(scene), None))
        .collect();
    // The deck variant the person picked stays.
    let chosen = picked.is_some() && !adopt && state.deck.is_some();
    let stays = !adopt && (chosen || !deal_due(state.deck.as_ref(), &read.basis, &holds));
    let picked_reroll = picked
        .as_ref()
        .and_then(|deck| deck.get("reroll"))
        .and_then(Value::as_u64);
    DealPlan {
        read,
        picked_reroll,
        adopt,
        stays,
    }
}

/// The deck status shows, as service-deck.mjs deckFor reads it: the saved deck, or a new deal
/// when one is due (then `fresh`, for the caller's one bookkeeping write). None before the brief
/// is settled with no deck yet, and while the treatment pick is open.
/// A deck status dealt rides on the answer under this key; the service takes it out and saves it
/// as the agent state's `deck` in the call's one bookkeeping write (status writes nothing itself).
pub(crate) const DEALT_KEY: &str = "dealtDeck";

pub(crate) struct DeckFor {
    pub deck: Value,
    pub basis: String,
    pub fresh: bool,
}

/// The pick of a treatment is still open (brief-direction.mjs pickOpen).
fn pick_open(state: &kino_store::AgentState, doc: &kino_schema::Document) -> bool {
    let seconds = doc
        .scenes
        .iter()
        .map(|scene| scene.duration)
        .fold(0.0, f64::max);
    let waived = doc
        .check_waivers
        .iter()
        .flatten()
        .any(|waiver| waiver.code == "treatments" && waiver.target == "*");
    let picked = state
        .brief
        .as_ref()
        .and_then(|brief| brief.get("treatments"))
        .and_then(|treatments| treatments.get("picked"))
        .is_some_and(crate::brief_save::truthy);
    crate::brief_save::has_brief(state.brief.as_ref())
        && seconds >= crate::references::REFERENCE_SKIP_UNDER
        && !waived
        && !picked
}

pub(crate) async fn deck_for(
    svc: &AgentService,
    project_id: &str,
    doc: &kino_schema::Document,
    state: &kino_store::AgentState,
) -> Option<DeckFor> {
    let settled = state
        .brief
        .as_ref()
        .is_some_and(crate::brief_save::is_settled);
    if (state.deck.is_none() && !settled) || pick_open(state, doc) {
        return None;
    }
    let plan = deal_plan(svc, doc, state);
    if plan.stays {
        let deck = state.deck.clone()?;
        return Some(DeckFor {
            deck,
            basis: plan.read.basis,
            fresh: false,
        });
    }
    let recent = svc
        .agent_state()
        .recent_decks(project_id, RECENT_PROJECTS)
        .await
        .unwrap_or_default();
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let current = state
        .deck
        .as_ref()
        .and_then(|deck| deck.get("reroll"))
        .and_then(Value::as_u64)
        .unwrap_or(0);
    let reroll = if plan.adopt {
        plan.picked_reroll.unwrap_or(0)
    } else {
        current
    };
    let mut deck = new_deal(project_id, reroll as u32, &plan.read, &recent, &now);
    if plan.adopt {
        deck["lockedBy"] = json!("pick");
    }
    Some(DeckFor {
        deck,
        basis: plan.read.basis,
        fresh: true,
    })
}

/// "for your words: "glow" -> accent-hit; ..." (engine/askWords.js askLine), or "".
fn ask_line(asked: &[Value]) -> String {
    let found: Vec<String> = asked
        .iter()
        .map(|entry| format!("\"{}\" -> {}", str_of(entry, "word"), str_of(entry, "name")))
        .collect();
    if found.is_empty() {
        String::new()
    } else {
        format!("for your words: {}", found.join("; "))
    }
}

/// The cards dealt on the person's labels or the footage's facts, each with its why
/// (deck.mjs deckWhyLine), or "".
fn deck_why_line(deck: &Value) -> String {
    let told: Vec<String> = cards_of(deck)
        .into_iter()
        .filter(|card| matches!(str_of(card, "why"), "seen" | "fact"))
        .map(|card| format!("{} {}", str_of(card, "tag"), card_why(card, deck)))
        .collect();
    if told.is_empty() {
        String::new()
    } else {
        format!("from: {}", told.join(" · "))
    }
}

/// The deck's lines in status (deck.mjs deckStatusLine): the hand, a note when the material or
/// the spec changed since the deal, why cards were dealt, and the moves the person's words asked.
pub(crate) fn deck_status_line(deck: &Value, basis: &str) -> String {
    let changed = if deck.get("basis").and_then(Value::as_str) == Some(basis) {
        ""
    } else {
        " (material or spec changed: notes deck reroll:true deals again)"
    };
    let mut line = format!("{}{changed}", deck_line(deck));
    let why = deck_why_line(deck);
    if !why.is_empty() {
        line.push('\n');
        line.push_str(&why);
    }
    let asked = deck
        .get("asked")
        .and_then(Value::as_array)
        .map(|list| ask_line(list))
        .unwrap_or_default();
    if !asked.is_empty() {
        line.push('\n');
        line.push_str(&asked);
    }
    line
}

/// notes {action:"deck"}: read the hand, deal again (reroll) or swap a card. A deal is saved in
/// the project's agent state in one write, the swap with it.
pub(crate) async fn notes_deck(
    svc: &AgentService,
    project_id: &str,
    input: &Value,
) -> Result<ToolResponse, AgentError> {
    let request = deck_request(input).map_err(AgentError::InvalidInput)?;
    let entry = svc
        .store()
        .get_project_readonly(project_id)
        .await?
        .ok_or_else(|| AgentError::NotFound(format!("Project \"{project_id}\" not found.")))?;
    let doc = &entry.document;
    let state = svc.agent_state().read(project_id).await?;
    let DealPlan {
        read,
        picked_reroll,
        adopt,
        stays,
    } = deal_plan(svc, doc, &state);
    let keep = !request.reroll && stays;
    if keep && request.swap.is_none() {
        let deck = state.deck.clone().unwrap_or(Value::Null);
        return Ok(ToolResponse::ok(deck_data(&deck), deck_text(&deck, "")));
    }
    let recent = if keep {
        Vec::new()
    } else {
        svc.agent_state()
            .recent_decks(project_id, RECENT_PROJECTS)
            .await
            .unwrap_or_default()
    };
    let now = chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true);
    let avoids = read
        .style
        .as_ref()
        .map(|style| style.avoids.clone())
        .unwrap_or_default();
    let swap = request.swap.clone();
    let reroll = request.reroll;
    let answer = svc
        .agent_state()
        .update(project_id, |draft| {
            if !keep {
                let current = draft
                    .deck
                    .as_ref()
                    .and_then(|deck| deck.get("reroll"))
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let next_reroll = if reroll {
                    current + 1
                } else if adopt {
                    picked_reroll.unwrap_or(0)
                } else {
                    current
                };
                let mut deck = new_deal(project_id, next_reroll as u32, &read, &recent, &now);
                // A picked deck variant locks its deal: the person chose it.
                if adopt && !reroll {
                    deck["lockedBy"] = json!("pick");
                }
                draft.deck = Some(deck);
            }
            let deck = draft.deck.clone().unwrap_or(Value::Null);
            let Some(swap) = swap else {
                let said = if reroll {
                    format!(
                        "dealt again (deal {}).",
                        deck.get("reroll").and_then(Value::as_u64).unwrap_or(0) + 1
                    )
                } else {
                    String::new()
                };
                return Ok((deck_text(&deck, &said), deck_data(&deck)));
            };
            if let Some(problem) = swap_problem(&deck, &swap, &avoids) {
                return Err(problem);
            }
            let next = apply_swap(&deck, &swap, &now);
            let said = format!(
                "swapped {} for {}.",
                str_of(&swap, "out"),
                str_of(&swap, "in")
            );
            let answer = (deck_text(&next, &said), deck_data(&next));
            draft.deck = Some(next);
            Ok(answer)
        })
        .await?;
    match answer {
        Ok((text, data)) => Ok(ToolResponse::ok(data, text)),
        Err(problem) if problem.contains("used its") => {
            Ok(ToolResponse::error("swap_limit", problem))
        }
        Err(problem) => Err(AgentError::InvalidInput(problem)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // The hand engine/deck.js and deck.mjs answer for (seed 784, scratch run of the original).
    fn hand() -> Value {
        json!({
            "seed": 784, "reroll": 1,
            "cards": [
                { "tag": "blur-through", "group": "transition", "why": "deal" },
                { "tag": "type-letters", "group": "type", "why": "spec" },
                { "tag": "cut_out", "group": "made", "why": "fact", "fact": "subject" },
            ],
            "setPiece": { "kind": "move", "name": "light-shape", "tags": [] },
            "swaps": [], "basis": "b", "material": "video, text", "awayFrom": ["p1"],
            "dealtAt": "2026-12-17T00:00:00.000Z", "used": [], "media": [], "story": "",
            "facts": { "subjectClips": 2 },
        })
    }

    #[test]
    fn deck_text_and_swaps_answer_as_the_original() {
        let deck = hand();
        assert_eq!(
            deck_text(&deck, "dealt again (deal 2)."),
            [
                "dealt again (deal 2).",
                "deck (seed 784): blur-through, type-letters, cut_out, set piece: light-shape; swaps left 2",
                "for: video, text · spec: type-letters · away from 1 recent project",
                "- blur-through (transition): the picture blurs out and the next blurs in; fits soft changes inside one place or one idea",
                "- type-letters (type): text is revealed letter by letter; fits titles, typing, a name · your style spec",
                "- cut_out (made, op): the subject cut out of a clip: an outline, a silhouette, words behind it; edit {ops:[{op:\"cut_out\", layer:\"<clip>\", output:\"outline\"}]} · a face or marked subject in 2 clips",
                "- light-shape (set piece, move {name:\"light-shape\"}): glow plates, light bars, floor streaks, halos",
                "Build each card where it fits (deck_unused warns under half). swap {out, in, why} (2 left); reroll:true deals again.",
            ]
            .join("\n")
        );
        // status: the hand, the change note when the basis moved, and the cards dealt on facts.
        let head = "deck (seed 784): blur-through, type-letters, cut_out, set piece: light-shape; swaps left 2";
        let why = "from: cut_out a face or marked subject in 2 clips";
        assert_eq!(deck_status_line(&deck, "b"), format!("{head}\n{why}"));
        assert_eq!(
            deck_status_line(&deck, "c"),
            format!("{head} (material or spec changed: notes deck reroll:true deals again)\n{why}")
        );
        // A set piece their words named says so; the answer and status list every asked move.
        let mut asked = deck.clone();
        asked["setPiece"]["word"] = json!("glow");
        asked["asked"] = json!([{ "word": "glow", "name": "light-shape", "named": false }]);
        let text = deck_text(&asked, "");
        assert!(
            text.contains(
                "halos · your words: \"glow\"\nfor your words: \"glow\" -> light-shape\nBuild"
            ),
            "{text}"
        );
        assert!(
            deck_status_line(&asked, "b").ends_with("\nfor your words: \"glow\" -> light-shape")
        );
        // A made card's call names the project's own clip, line and song (facts.slots).
        let slots =
            json!({ "clip": "Hero", "lineClip": "Talk", "line": "say \"hi\"", "song": "Song" });
        assert_eq!(
            card_call("keep_line", Some(&slots)),
            "edit {ops:[{op:\"keep_line\", layer:\"Talk\", line:\"say 'hi'\", duck:\"Song\"}]}"
        );
        assert_eq!(
            card_call("cut_out", Some(&slots)),
            "edit {ops:[{op:\"cut_out\", layer:\"Hero\", output:\"outline\"}]}"
        );
        let ask = |swap: Value| swap_problem(&deck, &swap, &[]);
        assert_eq!(
            ask(json!({ "out": "blur-through", "in": "cut", "why": "too slow" })).as_deref(),
            Some("cut cannot be a card: it is a plain default or a rhythm, not a designed choice.")
        );
        assert_eq!(
            ask(json!({ "out": "nope", "in": "dissolve", "why": "too slow" })).as_deref(),
            Some(
                "\"nope\" is not in the hand; the cards are blur-through, type-letters, cut_out, light-shape."
            )
        );
        assert!(
            ask(json!({ "out": "blur-through", "in": "dissolve", "why": "no" }))
                .is_some_and(|p| p.starts_with("swap needs why: 3 to 120 characters"))
        );
        let swap = json!({ "out": "blur-through", "in": "dissolve", "why": "too slow here " });
        assert_eq!(ask(swap.clone()), None);
        let next = apply_swap(&deck, &swap, "2026-12-17T00:00:01.000Z");
        let text = deck_text(&next, "");
        assert!(text.starts_with("deck (seed 784): dissolve, type-letters, cut_out, set piece: light-shape; swaps left 1\n"), "{text}");
        assert!(text.contains("\n- dissolve (transition): two full-frame pictures cross, one fading in over the other; fits screen recordings, time passing, a calm or dreamy tone · swapped in\n"), "{text}");
        assert!(text.ends_with("swapped: blur-through → dissolve (too slow here)\nBuild each card where it fits (deck_unused warns under half). swap {out, in, why} (1 left); reroll:true deals again."), "{text}");
        // The second swap uses the last; the third is refused.
        let last = apply_swap(
            &next,
            &json!({ "out": "dissolve", "in": "fade-black", "why": "still slow" }),
            "t",
        );
        assert!(
            ask_on(
                &last,
                json!({ "out": "fade-black", "in": "dissolve", "why": "again" })
            )
            .is_some_and(|p| p.starts_with("This deal has used its 2 swaps."))
        );
        assert_eq!(deck_data(&last)["deck"].get("basis"), None);
    }

    fn ask_on(deck: &Value, swap: Value) -> Option<String> {
        swap_problem(deck, &swap, &[])
    }

    #[test]
    fn deck_requests_and_due_deals_follow_the_original() {
        assert_eq!(
            deck_request(&json!({ "action": "deck", "seed": 3 })),
            Err("deck takes reroll or swap, not seed.".to_string())
        );
        assert_eq!(
            deck_request(&json!({ "reroll": false })),
            Err("reroll is true: deal a new hand.".to_string())
        );
        assert_eq!(
            deck_request(&json!({ "reroll": true, "swap": {} })),
            Err("Send reroll or swap, not both.".to_string())
        );
        // A changed basis deals again until a card is swapped, used, held or the deck is locked.
        let deck = hand();
        assert!(deal_due(None, "b", &[]));
        assert!(!deal_due(Some(&deck), "b", &[]));
        assert!(deal_due(Some(&deck), "new", &[]));
        assert!(!deal_due(Some(&deck), "new", &["cut_out".to_string()]));
        let mut locked = deck.clone();
        locked["lockedBy"] = json!("compose");
        assert!(!deal_due(Some(&locked), "new", &[]));
        assert_eq!(material_words(&Material::default()), "no material yet");
        let shapes = Material {
            known: true,
            ..Material::default()
        };
        assert_eq!(material_words(&shapes), "shapes only");
    }

    #[test]
    fn keep_line_slot_is_the_first_whole_line_a_layer_plays_at_speed_1() {
        use kino_audio_plan::speech::ClipLine;
        use kino_schema::{LayerType, create_document, create_layer_with_id};
        let clip = |id: &str, src: &str, (start, length, offset): (f64, f64, f64)| {
            let mut layer = create_layer_with_id(LayerType::Video, id);
            layer.name = id.to_string();
            layer.src = src.to_string();
            (layer.media_start, layer.media_duration, layer.media_offset) = (start, length, offset);
            layer
        };
        let mut scene = create_document().scenes[0].clone();
        scene.duration = 10.0;
        // Wide plays file seconds 5 to 8 at scene 0 to 3; Talk plays 0 to 4 at scene 4 to 8.
        scene.layers = vec![
            clip("Wide", "media:a", (0.0, 3.0, 5.0)),
            clip("Talk", "media:b", (4.0, 4.0, 0.0)),
        ];
        let line = |text: &str, start: f64, end: f64| ClipLine {
            text: text.to_string(),
            start,
            end,
            english: None,
        };
        let mut lines_of = |src: &str| match src {
            // Not in the stretch Wide plays, cut short, then whole at scene 2 s.
            "media:a" => vec![
                line("before", 1.0, 2.0),
                line("cut…", 5.5, 6.0),
                line("later", 7.0, 7.5),
            ],
            _ => vec![line("hi there", 0.5, 1.2)],
        };
        let (layer, text) = first_played_line(&scene, &mut lines_of).expect("a played line");
        assert_eq!((layer.name.as_str(), text.as_str()), ("Wide", "later"));
        // The facts and labels a deal read go into the saved deck (deck.mjs newDeal).
        let state = kino_store::AgentState::default();
        let found = DeckEvidence {
            facts: FootageFacts {
                face_clips: 1,
                lines: 2,
                dark_clips: 0,
            },
            evidence: vec![Evidence {
                name: "whip-pan".into(),
                refs: vec!["yt:a".into()],
            }],
            labeled_refs: 3,
            slots: Some(json!({ "lineClip": "Wide", "line": "later" })),
        };
        let read = reading(&json!({ "scenes": [] }), &state, found);
        assert!(
            read.basis.contains(r#""seen":["whip-pan:1"]"#),
            "{}",
            read.basis
        );
        let deck = new_deal("p", 0, &read, &[], "t");
        assert_eq!(
            deck["facts"],
            json!({ "lines": 2, "subjectClips": 1, "labeledRefs": 3,
                "slots": { "lineClip": "Wide", "line": "later" } })
        );
    }
}
