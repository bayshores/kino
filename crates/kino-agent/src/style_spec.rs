//! Brief style-spec validation, partial merging, and normalization for
//! `notes {action:"brief", fields:{style}}`: `style_problem` (collects all problems), `merge_style` (a
//! partial update over the saved spec, with where each list came from and the waiver a changed
//! direction drops) and cleanStyle (the spec as saved: trimmed, without empty lists).
//! Plain functions over JSON; nothing is read or written here.

use serde_json::{Map, Value, json};
use std::sync::LazyLock;

use crate::brief_save::Refusal;

const TAGS: usize = 16;
const LINES: usize = 8;
const TEXT: usize = 120;
const REF: usize = 120;
const QUOTE: usize = 200;
const BEATS: usize = 16;
const MOVES: usize = 4;
const REJECTED: usize = 12;
const IDEA: usize = 120;
const SIGNATURES: usize = 2;
const MOMENTS: usize = 3;
const SHORT: usize = 80;
const SPEC_KEYS: [&str; 17] = [
    "wants",
    "avoids",
    "lines",
    "by",
    "quote",
    "spine",
    "fonts",
    "accent",
    "moves",
    "logo",
    "rejected",
    "waived",
    "idea",
    "type",
    "signatures",
    "moments",
    "sources",
];
const BEAT_ROLES: [&str; 11] = [
    "hook",
    "problem",
    "turn",
    "product",
    "how",
    "proof",
    "signature",
    "breath",
    "payoff",
    "end",
    "coda",
];
const SOURCE_FIELDS: [&str; 3] = ["wants", "avoids", "moves"];
const SOURCES: [&str; 4] = ["you", "guessed", "copied", "dealt"];
const TEXT_ROLES: [&str; 5] = ["caption", "display", "label", "stat", "quote"];
const LINE_KEYS: [&str; 4] = ["text", "ref", "at", "tags"];
const SIGNATURE_KEYS: [&str; 5] = ["beat", "what", "source", "why", "at"];
const SIGNATURE_EXAMPLE: &str = "[{beat:3, what:\"the note flies into a card\", source:\"deck.png, the review screen\", why:\"only this app turns notes into cards\"}]";
const SUBJECT_EXAMPLE: &str = "[{beat:3, what:\"freeze on the last shot as it drops\", source:\"F2.4, the final shot\", why:\"the miss twice, then this: only her season has it\"}]";
/// The subject wording of an edit of a subject in footage (the original's ONLY.subject.only).
const SUBJECT_ONLY: &str = "only this subject and its footage";

static TECHNIQUE_TAGS: LazyLock<Vec<String>> = LazyLock::new(|| {
    kino_quality::techniques::TECHNIQUES
        .iter()
        .map(|t| t.tag.to_string())
        .collect()
});

fn has_text(value: &Value) -> bool {
    value.as_str().is_some_and(|s| !s.trim().is_empty())
}

/// Characters as the original counts them (UTF-16 units).
fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

fn short_text(value: &Value, most: usize) -> bool {
    has_text(value) && length(value.as_str().unwrap_or("").trim()) <= most
}

/// How long a text that breaks its limit is now, for the refusal.
fn it_has(value: &Value) -> String {
    match value.as_str().map(|text| length(text.trim())) {
        Some(count) if count > 0 => format!(" (it has {count})"),
        _ => String::new(),
    }
}

fn number(value: &Value, low: f64, high: f64) -> bool {
    value
        .as_f64()
        .is_some_and(|n| n.is_finite() && n >= low && n <= high)
}

fn closest(word: &str, choices: &[&str]) -> Value {
    let owned: Vec<String> = choices.iter().map(|c| (*c).to_string()).collect();
    json!(crate::refs::closest(word, &owned, 3))
}

fn problem(message: impl Into<String>) -> Refusal {
    Refusal::new("bad_input", message)
}

fn is_tag(tag: &Value) -> bool {
    tag.as_str()
        .is_some_and(|t| TECHNIQUE_TAGS.iter().any(|known| known == t))
}

/// The tags nearest a word: the ones that contain it or that it contains first, then by spelling.
fn closest_tags(word: &str) -> Vec<String> {
    let lower = word.trim().to_lowercase();
    let mut near: Vec<String> = TECHNIQUE_TAGS
        .iter()
        .filter(|tag| {
            lower.chars().count() >= 3 && (tag.contains(&lower) || lower.contains(tag.as_str()))
        })
        .cloned()
        .collect();
    for tag in crate::refs::closest(&lower, &TECHNIQUE_TAGS, 3) {
        if !near.contains(&tag) {
            near.push(tag);
        }
    }
    near.truncate(3);
    near
}

fn tag_text(tag: &Value) -> String {
    match tag {
        Value::String(text) => text.clone(),
        Value::Null => "undefined".to_string(),
        other => other.to_string(),
    }
}

/// The problems with a list of tags: one for each tag that is not a technique, or none.
fn tags_problems(place: &str, list: &Value) -> Vec<Refusal> {
    let Some(list) = list.as_array() else {
        return vec![problem(format!(
            "style.{place} is a list of technique tags, such as [\"dissolve\", \"type-words\"] (library {{topic:\"techniques\"}})."
        ))];
    };
    let many = (list.len() > TAGS).then(|| {
        problem(format!(
            "style.{place} has {} tags; at most {TAGS}.",
            list.len()
        ))
    });
    let unknown = list
        .iter()
        .filter(|tag| !is_tag(tag))
        .map(|tag| {
            let text = tag_text(tag);
            let near = closest_tags(&text);
            let first = near.first().cloned().unwrap_or_default();
            problem(format!(
                "style.{place}: \"{text}\" is not a technique; the closest is {first}. library {{topic:\"techniques\"}} lists them."
            ))
            .with("didYouMean", json!(near))
        });
    many.into_iter().chain(unknown).collect()
}

fn yours(current: &Value) -> Refusal {
    let quote = current["quote"].as_str().unwrap_or("");
    Refusal::new(
        "yours",
        format!(
            "style is the person's (\"{quote}\"). Ask them in the chat, then save their new words with by:\"you\"."
        ),
    )
}

fn list_len(value: &Value) -> usize {
    value.as_array().map_or(0, Vec::len)
}

/// The problem with a spec, or None (the original's styleProblem). Every problem the spec has
/// comes in one answer: the first one's code and details, and all the messages. A null spec
/// removes it; the person's spec (by:"you") can only be replaced by another of theirs. `subject`:
/// an edit of a subject in footage, so the idea and signature help name the subject.
/// A style bible that saves as it is, shown when a call gets the shape wrong. `fonts` only for a
/// film with words.
pub(crate) const STYLE_EXAMPLE: &str = r#"fields:{style:{by:"guessed", idea:"the slowest car wins", signatures:[{beat:1, what:"the clock runs backward", source:"my idea", why:"viewers retell it"}], spine:[{role:"hook", from:0, to:3, purpose:"the question"}, {role:"signature", from:3, to:12, purpose:"the answer"}], fonts:{display:{family:"Syne", size:96}}}} (no words in the film: leave fonts out). Then their yes: style {by:"you", quote}; nobody to ask: style {waived:"why"}"#;

pub(crate) fn style_problem(
    spec: &Value,
    current: Option<&Value>,
    subject: bool,
) -> Option<Refusal> {
    let current_yours = current.is_some_and(|c| c["by"] == "you");
    if spec.is_null() {
        return current_yours.then(|| yours(current.unwrap()));
    }
    let Some(obj) = spec.as_object() else {
        return Some(problem(
            "style is {wants:[tags], avoids:[tags], lines:[{text, ref?, at?, tags?}], by:\"you\"|\"guessed\", quote?}, or null to remove it.",
        ));
    };
    let mut found: Vec<Refusal> = Vec::new();
    let extra: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !SPEC_KEYS.contains(k))
        .collect();
    if let Some(first) = extra.first() {
        found.push(
            problem(format!(
                "style takes {}, not {}.",
                SPEC_KEYS.join(", "),
                extra.join(", ")
            ))
            .with("didYouMean", closest(first, &SPEC_KEYS)),
        );
    }
    for place in ["wants", "avoids"] {
        if obj.contains_key(place) {
            found.extend(tags_problems(place, &spec[place]));
        }
    }
    let avoids: Vec<&Value> = spec["avoids"].as_array().into_iter().flatten().collect();
    let both: Vec<String> = spec["wants"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|tag| avoids.contains(tag))
        .map(tag_text)
        .collect();
    if !both.is_empty() {
        found.push(problem(format!(
            "style wants and avoids {}; keep each tag in one list.",
            both.join(", ")
        )));
    }
    found.extend(lock_problems(spec, subject));
    let truthy = |key: &str| match &spec[key] {
        Value::String(text) => !text.is_empty(),
        Value::Null | Value::Bool(false) => false,
        _ => true,
    };
    let any = [
        "wants",
        "avoids",
        "moves",
        "spine",
        "rejected",
        "signatures",
        "moments",
    ]
    .iter()
    .any(|key| list_len(&spec[*key]) > 0)
        || truthy("idea");
    if !any {
        found.push(problem("style needs a tag in wants or avoids: the techniques the references use, or the ones to stay away from."));
    }
    if obj.contains_key("lines") {
        match spec["lines"].as_array().filter(|l| l.len() <= LINES) {
            None => found.push(problem(format!(
                "style.lines is a list of up to {LINES} lines {{text, ref?, at?, tags?}}."
            ))),
            Some(lines) => {
                for (index, line) in lines.iter().enumerate() {
                    found.extend(line_problems(index, line));
                }
            }
        }
    }
    let by = &spec["by"];
    if by != "you" && by != "guessed" {
        found.push(problem("style.by is \"you\" (the person asked for this style; send quote, their words) or \"guessed\" (your reading of the references)."));
    }
    if by == "you" {
        if !has_text(&spec["quote"]) {
            found.push(Refusal::new("quote_needed", "style is by:\"you\", so it needs quote: the person's exact words from the chat. If they did not say it, send by:\"guessed\" with lines that name the reference and the time (ref, at)."));
        } else if length(spec["quote"].as_str().unwrap_or("").trim()) > QUOTE {
            found.push(problem(format!(
                "style.quote is up to {QUOTE} characters; copy the part that says it."
            )));
        }
    } else if has_text(&spec["quote"]) {
        found.push(problem("style is by:\"guessed\", so it has no quote. If the person said it, send by:\"you\" with the quote."));
    }
    if obj.contains_key("sources") {
        let how = format!(
            "style.sources is {{avoids:\"copied\", moves:\"dealt\"}}: for {}, one of {}",
            SOURCE_FIELDS.join(", "),
            SOURCES.join(", ")
        );
        match spec["sources"].as_object() {
            None => found.push(problem(format!("{how}."))),
            Some(sources) => {
                for (key, value) in sources {
                    let field = SOURCE_FIELDS.contains(&key.as_str());
                    let source = value.as_str().filter(|v| SOURCES.contains(v));
                    if !field || source.is_none() {
                        let word = if field { tag_text(value) } else { key.clone() };
                        let choices: &[&str] = if field { &SOURCES } else { &SOURCE_FIELDS };
                        found.push(
                            problem(format!("{how}, not {key}:{value}."))
                                .with("didYouMean", closest(&word, choices)),
                        );
                    } else if source == Some("you") && by != "you" {
                        found.push(problem(format!(
                            "style.sources.{key} is \"you\" only with by:\"you\" and their quote."
                        )));
                    }
                }
            }
        }
    }
    if current_yours && by == "guessed" {
        found.push(yours(current.unwrap()));
    }
    if found.len() <= 1 {
        return found.pop();
    }
    let messages: Vec<&str> = found.iter().map(|p| p.message.as_str()).collect();
    let mut first = found[0].clone();
    first.message = format!("{} problems in style: {}", found.len(), messages.join(" "));
    Some(first)
}

fn line_problems(index: usize, line: &Value) -> Vec<Refusal> {
    let place = format!("style.lines[{index}]");
    let Some(obj) = line.as_object() else {
        return vec![problem(format!("{place} is {{text, ref?, at?, tags?}}."))];
    };
    let mut found = Vec::new();
    let extra: Vec<&str> = obj
        .keys()
        .map(String::as_str)
        .filter(|k| !LINE_KEYS.contains(k))
        .collect();
    // Inspire's suggested lines carry guess:true; a line goes in the spec once it is confirmed.
    if extra.contains(&"guess") {
        found.push(problem(format!("{place} has guess: look at the reference's strips (look {{mode:\"reference\", ref, t}}), then send the lines you confirm without guess.")));
    } else if let Some(first) = extra.first() {
        found.push(
            problem(format!(
                "{place} takes {}, not {}.",
                LINE_KEYS.join(", "),
                extra.join(", ")
            ))
            .with("didYouMean", closest(first, &LINE_KEYS)),
        );
    }
    if !short_text(&line["text"], TEXT) {
        found.push(problem(format!(
            "{place}.text is 1 to {TEXT} characters: what the reference does."
        )));
    }
    if obj.contains_key("ref") && !short_text(&line["ref"], REF) {
        found.push(problem(format!(
            "{place}.ref names the reference (yt:<id>, a file or a link), up to {REF} characters."
        )));
    }
    if obj.contains_key("at") && !number(&line["at"], 0.0, f64::INFINITY) {
        found.push(problem(format!(
            "{place}.at is the second in the reference where it happens (a number, 0 or more)."
        )));
    } else if obj.contains_key("at") && !obj.contains_key("ref") {
        found.push(problem(format!(
            "{place} has at but no ref: name the reference the time is in."
        )));
    }
    if obj.contains_key("tags") {
        found.extend(tags_problems(
            &format!("lines[{index}].tags"),
            &line["tags"],
        ));
    }
    found
}

/// The problems with the direction lock's keys (spine, fonts, accent, moves, logo, rejected,
/// waived) and the idea's.
fn lock_problems(spec: &Value, subject: bool) -> Vec<Refusal> {
    let mut found = Vec::new();
    let has = |key: &str| spec.get(key).is_some();
    if has("spine") {
        let how = "style.spine is the beats in order: [{role:\"hook\", from:0, to:3, uses:[\"<layer>\"], purpose:\"<one sentence>\"}]";
        match spec["spine"]
            .as_array()
            .filter(|s| !s.is_empty() && s.len() <= BEATS)
        {
            None => found.push(problem(format!("{how}, 1 to {BEATS} beats."))),
            Some(spine) => {
                for (index, beat) in spine.iter().enumerate() {
                    let place = format!("style.spine[{index}]");
                    let role_ok = beat.is_object()
                        && has_text(&beat["role"])
                        && length(beat["role"].as_str().unwrap_or("")) <= 24;
                    if !role_ok {
                        found.push(problem(format!(
                            "{place}.role is {} or another short name. {how}.",
                            BEAT_ROLES.join(", ")
                        )));
                        continue;
                    }
                    let from = beat["from"].as_f64().unwrap_or(f64::NAN);
                    if !number(&beat["from"], 0.0, 3600.0)
                        || !number(&beat["to"], from + 0.1, 3600.0)
                    {
                        found.push(problem(format!(
                            "{place} needs from and to in seconds, to after from."
                        )));
                    }
                    if !has_text(&beat["purpose"])
                        || length(beat["purpose"].as_str().unwrap_or("")) > TEXT
                    {
                        found.push(problem(format!("{place}.purpose is one sentence (up to {TEXT} characters): what the beat does for the story.")));
                    }
                    if beat.get("uses").is_some()
                        && !beat["uses"]
                            .as_array()
                            .is_some_and(|uses| uses.iter().all(has_text))
                    {
                        found.push(problem(format!(
                            "{place}.uses lists the layer or media names the beat shows."
                        )));
                    }
                }
            }
        }
    }
    if has("fonts") {
        match spec["fonts"].as_object().filter(|f| !f.is_empty()) {
            None => found.push(problem("style.fonts is {caption:{family, size}, display:{...}, label:{...}}: one face per text role.")),
            Some(fonts) => {
                for (role, face) in fonts {
                    if !TEXT_ROLES.contains(&role.as_str()) {
                        found.push(
                            problem(format!(
                                "style.fonts takes {}, not {role}.",
                                TEXT_ROLES.join(", ")
                            ))
                            .with("didYouMean", closest(role, &TEXT_ROLES)),
                        );
                    } else if !face.is_object()
                        || !has_text(&face["family"])
                        || !number(&face["size"], 8.0, 600.0)
                    {
                        found.push(problem(format!(
                            "style.fonts.{role} is {{family:\"<font>\", size:<px at the video's size>}}."
                        )));
                    }
                }
            }
        }
    }
    if has("accent") {
        static HEX: LazyLock<regex_lite::Regex> =
            LazyLock::new(|| regex_lite::Regex::new(r"(?i)^#[0-9a-f]{6}$").unwrap());
        let accent = &spec["accent"];
        let ok = accent.is_object()
            && HEX.is_match(accent["color"].as_str().unwrap_or(""))
            && number(&accent["share"], 0.0, 1.0);
        if !ok {
            found.push(problem("style.accent is {color:\"#rrggbb\", share:0.1}: the accent and the most of the frame it may cover."));
        }
    }
    if has("moves") {
        match spec["moves"].as_array().filter(|m| m.len() <= MOVES) {
            None => found.push(problem(format!("style.moves is up to {MOVES} moves [{{tag, where}}]: a small vocabulary, each repeated as a motif."))),
            Some(moves) => {
                for (index, entry) in moves.iter().enumerate() {
                    if !entry.is_object() || !has_text(&entry["where"]) {
                        found.push(problem(format!(
                            "style.moves[{index}] is {{tag:\"<technique>\", where:\"<where it recurs>\"}}."
                        )));
                    } else {
                        found.extend(tags_problems(
                            &format!("moves[{index}].tag"),
                            &json!([entry["tag"]]),
                        ));
                    }
                }
            }
        }
    }
    if has("logo") {
        let logo = &spec["logo"];
        if !logo.is_object() || !has_text(&logo["asset"]) || !number(&logo["max"], 1.0, 6.0) {
            found.push(problem("style.logo is {asset:\"<logo layer or file>\", max:2}: one logo, shown at most max times."));
        }
    }
    if has("rejected") {
        let ok = spec["rejected"].as_array().is_some_and(|list| {
            list.len() <= REJECTED
                && list
                    .iter()
                    .all(|t| has_text(t) && length(t.as_str().unwrap_or("")) <= TEXT)
        });
        if !ok {
            found.push(problem(format!("style.rejected lists up to {REJECTED} texts the person turned down (each up to {TEXT} characters).")));
        }
    }
    if has("waived") && (!has_text(&spec["waived"]) || spec["by"] == "you") {
        found.push(problem("style.waived is why you lock it with no person to approve (by:\"guessed\"); with their approval send by:\"you\" and quote instead."));
    }
    found.extend(idea_problems(spec, subject));
    found
}

/// The problems with idea, type, signatures and moments. A beat is the index of a spine beat.
fn idea_problems(spec: &Value, subject: bool) -> Vec<Refusal> {
    let mut found = Vec::new();
    let has = |key: &str| spec.get(key).is_some();
    let example = if subject {
        SUBJECT_EXAMPLE
    } else {
        SIGNATURE_EXAMPLE
    };
    let beats = list_len(&spec["spine"]);
    let beat_ok = |beat: &Value| {
        beat.as_f64()
            .is_some_and(|b| b.fract() == 0.0 && b >= 0.0 && (beats == 0 || b < beats as f64))
    };
    let beat_help = if beats > 0 {
        format!("0 to {} (the index of a spine beat)", beats - 1)
    } else {
        "the index (0 = first) of a spine beat".to_string()
    };
    if has("idea") && !short_text(&spec["idea"], IDEA) {
        let help = if subject {
            format!(
                "what {SUBJECT_ONLY} can show, such as \"the rookie misses twice, then takes the last shot anyway\""
            )
        } else {
            "what only this product can show, such as \"your notes turn into a deck while you watch\"".to_string()
        };
        found.push(problem(format!(
            "style.idea is one sentence, 1 to {IDEA} characters{}: {help}.",
            it_has(&spec["idea"])
        )));
    }
    if has("type") && !short_text(&spec["type"], 60) {
        found.push(problem("style.type is the type direction, 1 to 60 characters: \"<family class>, <size>, <case>, <how it appears>\", from the references you studied."));
    }
    if has("signatures") {
        match spec["signatures"]
            .as_array()
            .filter(|s| !s.is_empty() && s.len() <= SIGNATURES)
        {
            None => found.push(problem(format!(
                "style.signatures is 1 or {SIGNATURES} designed moments: {example}."
            ))),
            Some(list) => {
                for (index, entry) in list.iter().enumerate() {
                    let place = format!("style.signatures[{index}]");
                    let extra: Vec<&str> = entry
                        .as_object()
                        .into_iter()
                        .flatten()
                        .map(|(k, _)| k.as_str())
                        .filter(|k| !SIGNATURE_KEYS.contains(k))
                        .collect();
                    if !entry.is_object() || !extra.is_empty() {
                        let not = if extra.is_empty() {
                            String::new()
                        } else {
                            format!(", not {}", extra.join(", "))
                        };
                        found.push(problem(format!(
                            "{place} is {{beat, what, source, why, at?}}{not}: {example}."
                        )));
                    }
                    if !entry.is_object() {
                        continue;
                    }
                    if !beat_ok(&entry["beat"]) {
                        found.push(problem(format!("{place}.beat is {beat_help}.")));
                    }
                    for key in ["what", "source", "why"] {
                        if !short_text(&entry[key], SHORT) {
                            let help = match (key, subject) {
                                ("what", _) => "the designed moment".to_string(),
                                ("source", false) => {
                                    "the material it uses (a file or screen, and the moment)"
                                        .to_string()
                                }
                                ("source", true) => {
                                    "the material it uses (a clip or found shot, and the moment)"
                                        .to_string()
                                }
                                (_, false) => "why only this product can show it".to_string(),
                                (_, true) => format!("why {SUBJECT_ONLY} can show it"),
                            };
                            found.push(problem(format!(
                                "{place}.{key} is 1 to {SHORT} characters{}: {help}.",
                                it_has(&entry[key])
                            )));
                        }
                    }
                    if entry.get("at").is_some() {
                        let at = entry["at"].as_array();
                        let ok = at.is_some_and(|at| {
                            at.len() == 2
                                && number(&at[0], 0.0, 3600.0)
                                && number(&at[1], at[0].as_f64().unwrap_or(f64::NAN) + 0.1, 3600.0)
                        });
                        if !ok {
                            found.push(problem(format!("{place}.at is [from, to] in seconds of the video, to after from, such as [12, 16].")));
                        }
                    }
                }
            }
        }
    }
    if has("moments") {
        match spec["moments"].as_array().filter(|m| m.len() <= MOMENTS) {
            None => found.push(problem(format!("style.moments is up to {MOMENTS} set pieces [{{tag:\"screen-zoom\", beat:3, what:\"<the moment>\"}}]: one-off techniques, not the recurring moves."))),
            Some(list) => {
                for (index, entry) in list.iter().enumerate() {
                    if !entry.is_object()
                        || !short_text(&entry["what"], SHORT)
                        || !beat_ok(&entry["beat"])
                    {
                        found.push(problem(format!("style.moments[{index}] is {{tag:\"<technique>\", beat:<{beat_help}>, what:\"<the moment, up to {SHORT} characters>\"}}{}.", it_has(&entry["what"]))));
                    }
                    if !entry.is_object() {
                        continue;
                    }
                    found.extend(tags_problems(
                        &format!("moments[{index}].tag"),
                        &json!([entry["tag"]]),
                    ));
                }
            }
        }
    }
    found
}

fn trimmed(value: &Value) -> Value {
    json!(value.as_str().unwrap_or("").trim())
}

fn unique(list: &Value) -> Value {
    let mut kept: Vec<Value> = Vec::new();
    for tag in list.as_array().into_iter().flatten() {
        if !kept.contains(tag) {
            kept.push(tag.clone());
        }
    }
    json!(kept)
}

/// The spec as it is saved (the original's cleanStyle): trimmed, without empty lists; a null
/// spec stays null.
pub(crate) fn clean_style(spec: &Value) -> Value {
    if spec.is_null() {
        return Value::Null;
    }
    let lines: Vec<Value> = spec["lines"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|line| {
            let mut kept = json!({ "text": trimmed(&line["text"]) });
            if line.get("ref").is_some() {
                kept["ref"] = trimmed(&line["ref"]);
            }
            if let Some(at) = line.get("at") {
                kept["at"] = at
                    .as_f64()
                    .map_or(at.clone(), |at| json!((at * 100.0).round() / 100.0));
            }
            if list_len(&line["tags"]) > 0 {
                kept["tags"] = unique(&line["tags"]);
            }
            kept
        })
        .collect();
    let mut out = Map::new();
    out.insert("wants".into(), unique(&spec["wants"]));
    out.insert("avoids".into(), unique(&spec["avoids"]));
    out.insert("lines".into(), json!(lines));
    if let Some(by) = spec.get("by") {
        out.insert("by".into(), by.clone());
    }
    if spec["by"] == "you" {
        out.insert("quote".into(), trimmed(&spec["quote"]));
    }
    if let Some(spine) = spec["spine"].as_array() {
        let beats: Vec<Value> = spine
            .iter()
            .map(|beat| {
                let mut kept = json!({
                    "role": beat["role"].as_str().unwrap_or("").trim().to_lowercase(),
                    "from": beat["from"],
                    "to": beat["to"],
                    "purpose": trimmed(&beat["purpose"]),
                });
                if list_len(&beat["uses"]) > 0 {
                    let uses: Vec<Value> = beat["uses"]
                        .as_array()
                        .into_iter()
                        .flatten()
                        .map(trimmed)
                        .collect();
                    kept["uses"] = json!(uses);
                }
                kept
            })
            .collect();
        out.insert("spine".into(), json!(beats));
    }
    for key in ["fonts", "accent", "moves", "logo"] {
        if let Some(value) = spec.get(key) {
            out.insert(key.into(), value.clone());
        }
    }
    if list_len(&spec["rejected"]) > 0 {
        let rejected: Vec<Value> = spec["rejected"]
            .as_array()
            .into_iter()
            .flatten()
            .map(trimmed)
            .collect();
        out.insert("rejected".into(), json!(rejected));
    }
    for key in ["waived", "idea", "type"] {
        if has_text(&spec[key]) {
            out.insert(key.into(), trimmed(&spec[key]));
        }
    }
    if list_len(&spec["signatures"]) > 0 {
        let list: Vec<Value> = spec["signatures"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|entry| {
                let mut kept = json!({
                    "beat": entry["beat"],
                    "what": trimmed(&entry["what"]),
                    "source": trimmed(&entry["source"]),
                    "why": trimmed(&entry["why"]),
                });
                if entry["at"].is_array() {
                    kept["at"] = entry["at"].clone();
                }
                kept
            })
            .collect();
        out.insert("signatures".into(), json!(list));
    }
    if list_len(&spec["moments"]) > 0 {
        let list: Vec<Value> = spec["moments"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|entry| json!({ "tag": entry["tag"], "beat": entry["beat"], "what": trimmed(&entry["what"]) }))
            .collect();
        out.insert("moments".into(), json!(list));
    }
    // Sources: only lists it has whose source is not its by.
    if let Some(sources) = spec["sources"].as_object() {
        let kept: Map<String, Value> = SOURCE_FIELDS
            .iter()
            .filter(|field| {
                let source = &sources.get(**field).cloned().unwrap_or(Value::Null);
                has_text(source) && *source != spec["by"] && list_len(&spec[**field]) > 0
            })
            .map(|field| (field.to_string(), sources[*field].clone()))
            .collect();
        if !kept.is_empty() {
            out.insert("sources".into(), Value::Object(kept));
        }
    }
    Value::Object(out)
}

/// What changes the direction, so a waiver given for the old one no longer holds (the original's
/// directionChange): another idea, a saved signature gone or rewritten, or another story (the
/// spine's roles in order). The names of what changed, or None.
fn direction_change(before: &Value, after: &Value) -> Option<String> {
    let norm = |value: &Value| {
        value
            .as_str()
            .map(|t| {
                t.split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" ")
                    .to_lowercase()
            })
            .unwrap_or_default()
    };
    let list = |value: &Value| value.as_array().cloned().unwrap_or_default();
    let roles = |value: &Value| {
        list(&value["spine"])
            .iter()
            .map(|b| norm(&b["role"]))
            .collect::<Vec<_>>()
            .join(">")
    };
    let mut changed = Vec::new();
    if !norm(&before["idea"]).is_empty() && norm(&before["idea"]) != norm(&after["idea"]) {
        changed.push("idea");
    }
    let after_sigs = list(&after["signatures"]);
    if list(&before["signatures"]).iter().any(|entry| {
        !after_sigs
            .iter()
            .any(|other| norm(&other["what"]) == norm(&entry["what"]))
    }) {
        changed.push("signatures");
    }
    if list_len(&before["spine"]) > 0 && roles(before) != roles(after) {
        changed.push("spine roles");
    }
    (!changed.is_empty()).then(|| changed.join(", "))
}

/// A style sent over a saved one is a partial update (the original's mergeStyle): its keys
/// replace the saved spec's (fonts merge per role and field; null removes a key), a tag moved to
/// the other list leaves the one it was in, each list keeps where it came from (sources), and a
/// waiver goes when the update changes the direction. Without by, a spec of the person's
/// (by:"you") cannot change.
pub(crate) fn merge_style(spec: &Value, current: Option<&Value>) -> Result<Value, Refusal> {
    let Some(current) = current.filter(|c| c.is_object()) else {
        return Ok(spec.clone());
    };
    if !spec.is_object() || (spec["by"] == "guessed" && current["by"] == "you") {
        return Ok(spec.clone());
    }
    if spec.get("by").is_none() && current["by"] == "you" {
        let quote = current["quote"].as_str().unwrap_or("");
        return Err(Refusal::new(
            "yours",
            format!(
                "style is the person's (\"{quote}\"). Ask them in the chat, then send the change with by:\"you\" and their new words."
            ),
        ));
    }
    let mut merged = clean_style(current);
    if spec["by"] == "you" {
        merged.as_object_mut().map(|m| m.remove("quote"));
        if spec.get("waived").is_none() {
            merged.as_object_mut().map(|m| m.remove("waived"));
        }
    }
    for (key, value) in spec.as_object().into_iter().flatten() {
        if value.is_null() {
            merged.as_object_mut().map(|m| m.remove(key));
        } else if key == "fonts" && value.is_object() && merged["fonts"].is_object() {
            for (role, face) in value.as_object().into_iter().flatten() {
                if face.is_object() && merged["fonts"][role].is_object() {
                    for (k, v) in face.as_object().into_iter().flatten() {
                        merged["fonts"][role][k] = v.clone();
                    }
                } else {
                    merged["fonts"][role] = face.clone();
                }
            }
        } else {
            merged[key] = value.clone();
        }
    }
    for (list, other) in [("wants", "avoids"), ("avoids", "wants")] {
        if let Some(sent) = spec[list].as_array()
            && spec.get(other).is_none()
            && let Some(kept) = merged[other].as_array()
        {
            let kept: Vec<Value> = kept.iter().filter(|t| !sent.contains(t)).cloned().collect();
            merged[other] = json!(kept);
        }
    }
    // Sources: a list the update leaves as it was keeps where it came from. An approval
    // (by:"you") makes the wants and moves the person saw theirs, but never a copied or dealt
    // list, and never a guessed avoid. A changed list takes the update's source, else its by.
    if spec.get("sources").is_none() || spec["sources"].is_object() {
        let mut sources = Map::new();
        for field in SOURCE_FIELDS {
            let empty = json!([]);
            let after = merged.get(field).unwrap_or(&empty);
            let before = current.get(field).unwrap_or(&empty);
            let same = after == before;
            let was = current["sources"][field]
                .as_str()
                .or_else(|| current["by"].as_str())
                .unwrap_or("guessed")
                .to_string();
            let kept = spec["by"] != "you"
                || was == "copied"
                || was == "dealt"
                || (field == "avoids" && was == "guessed");
            let source = match spec["sources"].get(field) {
                Some(sent) if !sent.is_null() => sent.clone(),
                _ if same => json!(if kept { was.as_str() } else { "you" }),
                _ => merged["by"].clone(),
            };
            if !source.is_null() {
                sources.insert(field.to_string(), source);
            }
        }
        merged["sources"] = Value::Object(sources);
    }
    if spec.get("waived").is_none()
        && has_text(&merged["waived"])
        && direction_change(current, &merged).is_some()
    {
        merged.as_object_mut().map(|m| m.remove("waived"));
    }
    Ok(merged)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_style_is_checked_whole_and_saved_trimmed() {
        // Every problem comes in one answer, with the first one's code and details.
        let refused = style_problem(
            &json!({ "wants": ["glitchy"], "avoids": ["dissolve"], "lines": [{ "text": "x", "guess": true }], "by": "you" }),
            None,
            false,
        )
        .unwrap();
        assert_eq!(refused.code, "bad_input");
        assert!(
            refused.message.starts_with(
                "3 problems in style: style.wants: \"glitchy\" is not a technique; the closest is "
            ),
            "{}",
            refused.message
        );
        assert!(
            refused
                .message
                .contains("style.lines[0] has guess: look at the reference's strips")
        );
        assert!(refused.message.ends_with("If they did not say it, send by:\"guessed\" with lines that name the reference and the time (ref, at)."));
        assert!(
            refused.details["didYouMean"]
                .as_array()
                .is_some_and(|near| !near.is_empty())
        );
        // A guessed spec over the person's is theirs to change.
        let theirs = json!({ "wants": ["dissolve"], "by": "you", "quote": "soft fades" });
        let guessed = json!({ "wants": ["cut"], "by": "guessed" });
        assert_eq!(
            style_problem(&guessed, Some(&theirs), false).unwrap().code,
            "yours"
        );
        assert_eq!(
            style_problem(&Value::Null, Some(&theirs), false)
                .unwrap()
                .code,
            "yours"
        );
        assert!(style_problem(&guessed, None, false).is_none());
        // The example a refusal shows is itself accepted.
        let example = json!({ "by": "guessed", "idea": "the slowest car wins",
            "signatures": [{ "beat": 1, "what": "the clock runs backward", "source": "my idea",
                "why": "viewers retell it" }],
            "spine": [{ "role": "hook", "from": 0, "to": 3, "purpose": "the question" },
                { "role": "signature", "from": 3, "to": 12, "purpose": "the answer" }],
            "fonts": { "display": { "family": "Syne", "size": 96 } } });
        assert_eq!(style_problem(&example, None, false), None);
        // Saved: trimmed, tags once, quote only with by:"you", a source only when it is not by.
        let saved = clean_style(
            &json!({ "wants": ["cut", "cut"], "lines": [{ "text": " a ", "ref": "yt:x", "at": 1.234 }], "by": "guessed", "idea": " one ", "sources": { "wants": "dealt", "avoids": "copied" } }),
        );
        assert_eq!(
            saved,
            json!({ "wants": ["cut"], "avoids": [], "lines": [{ "text": "a", "ref": "yt:x", "at": 1.23 }], "by": "guessed", "idea": "one", "sources": { "wants": "dealt" } })
        );
    }

    #[test]
    fn an_approval_makes_unchanged_lists_the_persons_and_a_new_idea_drops_the_waiver() {
        let current = json!({ "wants": ["cut"], "avoids": ["dissolve"], "lines": [], "by": "guessed", "idea": "first idea", "waived": "no one watching", "rev": 2 });
        let approved =
            merge_style(&json!({ "by": "you", "quote": "yes" }), Some(&current)).unwrap();
        assert_eq!(
            approved["sources"],
            json!({ "wants": "you", "avoids": "guessed", "moves": "you" })
        );
        assert!(approved.get("waived").is_none() && approved.get("rev").is_none());
        let renamed = merge_style(&json!({ "idea": "another idea" }), Some(&current)).unwrap();
        assert!(renamed.get("waived").is_none());
        let refined = merge_style(&json!({ "wants": ["dissolve"] }), Some(&current)).unwrap();
        assert_eq!(refined["waived"], "no one watching");
        assert_eq!(refined["avoids"], json!([]));
    }
}
