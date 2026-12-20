//! Treatments, as the original's treatments.mjs and sketch-step.mjs pickStep: before the build the
//! agent writes 5 small stories, each with how typical it is (p). kino drops the most typical and
//! shows the 3 least typical of the rest, one per who, type and move when it can; the person (or
//! the agent, when it is left to it) picks one, and the pick becomes the idea line and the style
//! spec's idea and type.
//!
//! Saved as brief.treatments = {list, dropped, shown:[indexes], picked:{label, index, by, quote?,
//! why?}|null, rev, at}. Plain functions over JSON; no file is read or written here.
//!
//! The dropped treatment is a 4th pick (D) when it names the origin search's word (state.origin)
//! or the person's message names only it (the ask words); the ask's pick lines start with the
//! origin line. Not ported: the sketch round's app branches (the app is never "seen").

use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use kino_schema::{
    AccentDna, ActDna, ActRole, CameraMoveKind, DirectionDna, DnaStyleVector, ExtractedMove,
    GradeActTint, GradeDna, GradePolarity, OklabBand, REF_DNA_VERSION, ShotScale, SoundDna,
    TransitionKind, TypeAnchorZone, TypeBackdropStyle, TypeDna, TypeRevealKind,
};
use kino_store::{HouseMemoryRecord, RecentDeckEntry};
use regex_lite::Regex;
use serde_json::{Map, Value, json};

pub(crate) const TREATMENT_COUNT: usize = 5;
pub(crate) const SHOWN_COUNT: usize = 3;
pub(crate) const LABELS: [&str; 3] = ["A", "B", "C"];
const WHO_MIN: usize = 3;
const TYPE_MIN: usize = 3;
/// The brief log's question for a pick the person left to the agent ("your call").
pub(crate) const PICK_QUESTION: &str = "Which treatment (A, B or C)?";
const KEYS: [&str; 9] = [
    "idea", "who", "tension", "turn", "move", "ending", "type", "p", "source",
];
const TEXT_KEYS: [&str; 8] = [
    "idea", "who", "tension", "turn", "move", "ending", "type", "source",
];
const EXAMPLE: &str = "[{idea:\"the crew skates the city at dawn\", who:\"the crew\", tension:\"will they land it before the cops come?\", turn:\"the bridge gap, landed as the sun hits\", move:\"whip-pan between spots\", ending:\"the crew walking off the bridge at sunrise\", type:\"<family class, size, case, how it appears; each of the 5 differs>\", p:0.3, source:\"dawn.mp4, the empty bridge\"}, \u{2026}]";

/// The character limit of each treatment field.
pub(crate) fn limit(key: &str) -> usize {
    match key {
        "idea" | "quote" => 120,
        "who" => 40,
        "why" | "source" => 80,
        _ => 60,
    }
}

fn hint(key: &str) -> &'static str {
    match key {
        "who" => ": whose want or fear drives it: a person, a crew, a viewer, a thing",
        "tension" => ": what they want, fear or wonder before the turn",
        "turn" => ": the on-screen moment it flips",
        "ending" => ": the last image, from this material",
        "type" => {
            ": \"<family class>, <size>, <case>, <how it appears>\", from the references you studied; the 5 differ"
        }
        "source" => ": the material the move uses, such as \"review.mp4, the card flip at 0:12\"",
        _ => "",
    }
}

/// The same `who` twice: trimmed, lowercased, a leading "the", "a" or "an" dropped.
fn who_key(who: &str) -> String {
    static LEAD: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^(the|an?)\s+").unwrap());
    LEAD.replace(&who.trim().to_lowercase(), "").into_owned()
}

/// A treatment's p as a number from 0 to 1 (a number written as text counts), else None.
fn p_number(value: &Value) -> Option<f64> {
    let number = match value {
        Value::String(text) if !text.trim().is_empty() => text.trim().parse::<f64>().ok(),
        Value::Number(n) => n.as_f64(),
        _ => None,
    }?;
    (number.is_finite() && (0.0..=1.0).contains(&number)).then_some(number)
}

fn text_of<'a>(entry: &'a Value, key: &str) -> Option<&'a str> {
    entry[key]
        .as_str()
        .map(str::trim)
        .filter(|text| !text.is_empty())
}

fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The problem with a treatments save, or None. `current` is the saved brief.treatments.
/// `origin` (state.origin) and `asks` (the person's message texts) let a pick take KNOWN_LABEL,
/// the dropped treatment, when it names the origin word or only it names a word of their message
/// (known_dropped).
pub(crate) fn treatments_problem(
    value: &Value,
    current: Option<&Value>,
    origin: Option<&Value>,
    asks: &[String],
) -> Option<String> {
    if let Some(sent) = value.as_object().filter(|v| v.contains_key("pick")) {
        let extra: Vec<&str> = sent
            .keys()
            .map(String::as_str)
            .filter(|key| !["pick", "quote", "why"].contains(key))
            .collect();
        if !extra.is_empty() {
            let by = if extra.contains(&"by") {
                " Your own pick is {pick, why} (it is the agent's by having no quote); theirs is {pick, quote}."
            } else {
                ""
            };
            return Some(format!(
                "A pick takes pick, quote and why, not {}.{by}",
                extra.join(", ")
            ));
        }
        let Some(current) = current.filter(|c| !c["list"].is_null()) else {
            return Some("Save the 5 treatments first, then the pick.".to_string());
        };
        let known = known_dropped(current, origin, asks).is_some();
        if !sent["pick"]
            .as_str()
            .is_some_and(|p| LABELS.contains(&p) || (known && p == KNOWN_LABEL))
        {
            let (also, count) = if known {
                (
                    format!(", or {KNOWN_LABEL} (the dropped one, what this ask is known for)"),
                    SHOWN_COUNT + 1,
                )
            } else {
                (String::new(), SHOWN_COUNT)
            };
            return Some(format!(
                "pick is {}{also}: the letter the person chose from the {count} shown.",
                LABELS.join(", ")
            ));
        }
        let quote = sent.get("quote");
        if let Some(quote) = quote
            && !quote
                .as_str()
                .is_some_and(|q| !q.trim().is_empty() && length(q.trim()) <= limit("quote"))
        {
            return Some(format!(
                "quote is the person's words that picked it, 1 to {} characters; leave it out when it is your pick.",
                limit("quote")
            ));
        }
        let why = sent.get("why");
        if (why.is_some() || quote.is_none())
            && !why
                .and_then(Value::as_str)
                .is_some_and(|w| !w.trim().is_empty() && length(w.trim()) <= limit("why"))
        {
            return Some(format!(
                "why is 1 to {} characters, required on your own pick: why a viewer would retell it tomorrow and this material can carry it.",
                limit("why")
            ));
        }
        return None;
    }
    let Some(list) = value.as_array().filter(|l| l.len() == TREATMENT_COUNT) else {
        return Some(format!(
            "treatments is a list of {TREATMENT_COUNT}: {EXAMPLE} (or {{pick:\"A\", quote}} once the person picked)."
        ));
    };
    // Every problem of the list at once, each with its field, length and limit: one retry fixes all.
    let mut problems: Vec<String> = Vec::new();
    for (index, entry) in list.iter().enumerate() {
        let at = format!("treatments[{index}]");
        let Some(fields) = entry.as_object() else {
            problems.push(format!("{at} is {{{}}}.", KEYS.join(", ")));
            continue;
        };
        let extra: Vec<&str> = fields
            .keys()
            .map(String::as_str)
            .filter(|key| !KEYS.contains(key))
            .collect();
        if !extra.is_empty() {
            problems.push(format!(
                "{at} takes {}, not {}.",
                KEYS.join(", "),
                extra.join(", ")
            ));
        }
        for key in TEXT_KEYS {
            match entry[key].as_str().map(str::trim).filter(|t| !t.is_empty()) {
                None => problems.push(format!(
                    "{at}.{key} is 1 to {} characters{}.",
                    limit(key),
                    hint(key)
                )),
                Some(text) if length(text) > limit(key) => problems.push(format!(
                    "{at}.{key} is {} characters, limit {}.",
                    length(text),
                    limit(key)
                )),
                Some(_) => {}
            }
        }
        if p_number(&entry["p"]).is_none() {
            let it = match fields.get("p") {
                None => "missing".to_string(),
                Some(p) => format!("it is {p}"),
            };
            problems.push(format!(
                "{at}.p is a number 0 to 1 ({it}): how typical this story is."
            ));
        }
    }
    let texts = |key: &str| -> Vec<&str> {
        list.iter()
            .filter_map(|entry| entry.is_object().then(|| text_of(entry, key)).flatten())
            .collect()
    };
    let ideas = texts("idea");
    let distinct: BTreeSet<String> = ideas.iter().map(|idea| idea.to_lowercase()).collect();
    if ideas.len() > 1 && distinct.len() < ideas.len() {
        problems.push("Each treatment needs its own idea.".to_string());
    }
    let whos = texts("who");
    let mut counts: Vec<(String, usize, &str)> = Vec::new();
    for who in &whos {
        let key = who_key(who);
        match counts.iter_mut().find(|(have, _, _)| *have == key) {
            Some(row) => row.1 += 1,
            None => counts.push((key, 1, who)),
        }
    }
    if whos.len() == TREATMENT_COUNT && counts.len() < WHO_MIN {
        let most = counts.iter().fold(
            &counts[0],
            |best, row| if row.1 > best.1 { row } else { best },
        );
        problems.push(format!(
            "treatments: {} of {TREATMENT_COUNT} share who \"{}\"; give at least {WHO_MIN} different whos (now {}).",
            most.1,
            most.2,
            counts.len()
        ));
    }
    let typed = texts("type");
    let types: BTreeSet<String> = typed.iter().map(|t| t.to_lowercase()).collect();
    if typed.len() == TREATMENT_COUNT && types.len() < TYPE_MIN {
        problems.push(format!(
            "treatments: only {} different type directions; give at least {TYPE_MIN}, from different families, so a pick picks a look.",
            types.len()
        ));
    }
    match problems.len() {
        0 => None,
        1 => problems.pop(),
        n => Some(format!(
            "{} ({n} problems) Resend all {TREATMENT_COUNT} with these fixed.",
            problems.join(" ")
        )),
    }
}

/// The move a treatment's words name: one of kino's moves (or a sketch's own) by name, else by
/// plain words, or None (sketch-moves.mjs readMove).
pub(crate) fn read_move(text: &str) -> Option<String> {
    static NAMED: LazyLock<Vec<(String, Regex)>> = LazyLock::new(|| {
        kino_blocks::scene::moves::fields::SHEETS
            .iter()
            .map(|sheet| sheet.name.clone())
            .chain(["push", "pull", "fast-cuts", "card"].map(String::from))
            .map(|name| {
                let pattern = format!(
                    r"(?i)\b{}\b",
                    regex_lite::escape(&name).replace('-', "[- ]")
                );
                (name, Regex::new(&pattern).unwrap())
            })
            .collect()
    });
    static WORDS: LazyLock<Vec<(String, Regex)>> = LazyLock::new(|| {
        [
            ("push", r"\b(?:push(?:es|ing)?(?: in)?|zooms? (?:in(?:to)?|from)|falls? away|dolly in)\b"),
            ("pull", r"\b(?:pulls?[- ]out|pull back|zooms? out|reverse reveal|pulls? away)\b"),
            ("split-screen", r"\b(?:split|side by side|two panes|beside|next to)\b"),
            ("picture-in-picture", r"\b(?:inset|picture in picture|in (?:a|the) corner)\b"),
            ("count-up", r"\b(?:counter|counts?(?: up)?|counting|clock|ticking|tally|timer)\b"),
            ("fast-cuts", r"\b(?:montage|(?:every|each|per) (?:cut|beat)|faster and faster|beat[- ]cuts?|rapid cuts?|quick cuts?)\b"),
            ("card", r"\b(?:(?:type|title|text) cards?|on a card|hard[- ]cuts? to)\b"),
            ("whip-pan", r"\bwhips?\b"),
            ("freeze-shutter", r"\b(?:freeze\w*|freezes?[- ]frame|stops? dead)\b"),
            ("speed-ramp", r"\b(?:speed[- ]ramps?|slow[- ]mo\w*|slows? (?:down|into)|ramps?)\b"),
            ("beat-repeat", r"\b(?:stutters?|repeats? on|replay\w*)\b"),
            ("masked-type", r"\b(?:made of (?:the )?footage|through the letters|footage inside)\b"),
            ("zoom-through", r"\bzooms? through\b"),
            ("punch-in", r"\bpunch(?:es)?[- ]ins?\b"),
        ]
        .into_iter()
        .map(|(name, pattern)| (name.to_string(), Regex::new(&format!("(?i){pattern}")).unwrap()))
        .collect()
    });
    let first = |rows: &[(String, Regex)]| {
        let mut found: Option<(&str, usize)> = None;
        for (name, pattern) in rows {
            if let Some(at) = pattern.find(text).map(|m| m.start())
                && found.is_none_or(|(_, best)| at < best)
            {
                found = Some((name, at));
            }
        }
        found.map(|(name, _)| name.to_string())
    };
    first(&NAMED).or_else(|| first(&WORDS))
}

/// The 3 shown, least typical first: the most typical dropped, then one at a time the least
/// typical that adds the most of a new who, type and move; ties by p.
fn shown_of(list: &[Value], dropped: usize) -> Vec<usize> {
    let p = |index: usize| list[index]["p"].as_f64().unwrap_or(0.0);
    let mut rest: Vec<usize> = (0..list.len()).filter(|i| *i != dropped).collect();
    rest.sort_by(|a, b| p(*a).total_cmp(&p(*b)).then(a.cmp(b)));
    let key_of = |index: usize| {
        let entry = &list[index];
        let who = text_of(entry, "who").map_or_else(|| format!("#{index}"), who_key);
        let kind = text_of(entry, "type").map_or_else(|| format!("#{index}"), str::to_lowercase);
        let moved = read_move(entry["move"].as_str().unwrap_or("")).unwrap_or(format!("#{index}"));
        (who, kind, moved)
    };
    let (mut whos, mut types, mut moves) = (BTreeSet::new(), BTreeSet::new(), BTreeSet::new());
    let mut chosen: Vec<usize> = Vec::new();
    while chosen.len() < SHOWN_COUNT.min(rest.len()) {
        let score = |index: usize| {
            let (who, kind, moved) = key_of(index);
            usize::from(!whos.contains(&who))
                + usize::from(!types.contains(&kind))
                + usize::from(!moves.contains(&moved))
        };
        let mut left = rest.iter().copied().filter(|i| !chosen.contains(i));
        let mut best = left.next().expect("one left");
        for index in left {
            if score(index) > score(best) {
                best = index;
            }
        }
        let (who, kind, moved) = key_of(best);
        whos.insert(who);
        types.insert(kind);
        moves.insert(moved);
        chosen.push(best);
    }
    rest.into_iter().filter(|i| chosen.contains(i)).collect()
}

/// The treatments as saved: the list cleaned, the most typical (highest p, the first on a tie)
/// dropped and 3 shown, no pick; or, for a pick, the saved treatments with it.
pub(crate) fn clean_treatments(value: &Value, current: Option<&Value>) -> Value {
    if let (Some(sent), Some(current)) = (
        value.as_object().filter(|v| v.contains_key("pick")),
        current,
    ) {
        let label = sent["pick"].as_str().unwrap_or("A");
        // KNOWN_LABEL is the dropped one (treatments_problem allows it only when the ask names it).
        let index = if label == KNOWN_LABEL {
            current["dropped"].clone()
        } else {
            let position = LABELS.iter().position(|l| *l == label).unwrap_or(0);
            current["shown"][position].clone()
        };
        let quote = sent.get("quote").and_then(Value::as_str).map(str::trim);
        let mut picked = json!({ "label": label, "index": index, "by": if quote.is_some() { "you" } else { "guessed" } });
        if let Some(quote) = quote {
            picked["quote"] = json!(quote);
        }
        if let Some(why) = sent
            .get("why")
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|w| !w.is_empty())
        {
            picked["why"] = json!(why);
        }
        let mut saved = current.clone();
        saved["picked"] = picked;
        return saved;
    }
    let list: Vec<Value> = value
        .as_array()
        .map(Vec::as_slice)
        .unwrap_or_default()
        .iter()
        .map(|entry| {
            let mut clean = Map::new();
            for key in KEYS {
                if key == "p" {
                    let p = p_number(&entry["p"]).unwrap_or(0.0);
                    clean.insert("p".to_string(), json!((p * 100.0).round() / 100.0));
                } else if let Some(text) = entry[key].as_str() {
                    clean.insert(key.to_string(), json!(text.trim()));
                }
            }
            Value::Object(clean)
        })
        .collect();
    let p = |i: usize| list[i]["p"].as_f64().unwrap_or(0.0);
    let dropped = (0..list.len()).fold(0, |best, i| if p(i) > p(best) { i } else { best });
    let shown = shown_of(&list, dropped);
    json!({ "list": list, "dropped": dropped, "shown": shown, "picked": null })
}

/// The picked treatment, or None with no pick.
pub(crate) fn picked_entry(treatments: &Value) -> Option<&Value> {
    let index = treatments["picked"]["index"].as_u64()?;
    treatments["list"].get(index as usize)
}

/// The idea line a pick makes: the treatment's idea, by:"you" with their words, or guessed.
pub(crate) fn picked_idea(treatments: &Value) -> Option<Value> {
    let entry = picked_entry(treatments)?;
    let text = entry["idea"].clone();
    let picked = &treatments["picked"];
    Some(if picked["by"] == "you" {
        json!({ "text": text, "by": "you", "quote": picked["quote"] })
    } else {
        json!({ "text": text, "by": "guessed" })
    })
}

/// The picked treatment's type direction, or None.
pub(crate) fn picked_type(treatments: Option<&Value>) -> Option<String> {
    picked_entry(treatments?)?["type"]
        .as_str()
        .filter(|t| !t.is_empty())
        .map(String::from)
}

/// The reply that leaves the pick to the agent ("your call"), unless it says the opposite.
pub(crate) fn leaves_it_to_you(words: &str) -> bool {
    static YOURS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\byour call\b").unwrap());
    static NOT: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)(?:\bnot|n['\u{2019}]t|\bnever)\s+(?:(?:really|quite|just|entirely|actually|all)\s+)?your call\b").unwrap()
    });
    YOURS.is_match(words) && !NOT.is_match(words)
}

/// A source that names only words (copy, a tagline) or nothing: no picture or sound.
pub(crate) fn words_only(source: Option<&str>) -> bool {
    static PICTURE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\.(png|jpe?g|webp|gif|heic|mp4|mov|webm|m4v|mp3|wav|m4a|aiff?)\b|screen|footage|clip|shot|record|video|photo|image|picture|frame|camera|demo|\bui\b|interface|dashboard|sound|audio|voice|song|music|\bF\d+\.\d+\b").unwrap()
    });
    !PICTURE.is_match(source.unwrap_or(""))
}

/// The label of the dropped treatment when it is what the ask is known for: shown after the 3,
/// still pickable.
pub(crate) const KNOWN_LABEL: &str = "D";

/// The person's message texts, oldest first (brief.mjs asksOf).
pub(crate) fn ask_texts(brief: &Value) -> Vec<String> {
    brief["fields"]["ask"]
        .as_array()
        .map(|asks| {
            asks.iter()
                .filter_map(|entry| entry["text"].as_str())
                .filter(|text| !text.trim().is_empty())
                .map(String::from)
                .collect()
        })
        .unwrap_or_default()
}

// A word with a trailing "s" dropped (tower and towers are the same word), for the pick check.
fn word_key(word: &str) -> &str {
    if word.chars().count() > 3 {
        word.strip_suffix('s').unwrap_or(word)
    } else {
        word
    }
}

/// The fields of a treatment (idea, tension, turn, move, ending, source) that name `word`.
fn names_word(entry: &Value, word: &str) -> bool {
    let lower = word.to_lowercase();
    let want = word_key(&lower);
    ["idea", "tension", "turn", "move", "ending", "source"]
        .iter()
        .any(|key| {
            let text = entry[*key].as_str().unwrap_or("").to_lowercase();
            text.split(|c: char| !c.is_alphanumeric())
                .filter(|part| !part.is_empty())
                .any(|part| word_key(part) == want)
        })
}

/// The origin line's limit in characters (treatments.mjs ORIGIN_LINE_MAX).
const ORIGIN_LINE_MAX: usize = 200;

/// Text from a search result as one plain line: no control characters or double quotes, spaces
/// collapsed, cut at `limit` characters with "..." (treatments.mjs plainText).
fn plain_text(text: &str, limit: usize) -> String {
    let cleaned: String = text
        .chars()
        .map(|c| {
            if c <= '\u{1f}' || matches!(c, '\u{7f}' | '"' | '\u{201c}' | '\u{201d}') {
                ' '
            } else {
                c
            }
        })
        .collect();
    let clean = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    let units: Vec<u16> = clean.encode_utf16().collect();
    if units.len() <= limit {
        return clean;
    }
    let cut = String::from_utf16_lossy(&units[..limit.saturating_sub(3)]);
    format!("{}...", cut.trim_end())
}

/// The origin word kino found most often in the searched titles (state.origin, kept by the origin
/// search): (word, count, of, query), or None (no origin, skipped, no word) (treatments.mjs
/// originWord). The first of equal counts wins.
fn origin_word(origin: Option<&Value>) -> Option<(String, f64, f64, Option<String>)> {
    let mut best: Option<&Value> = None;
    for entry in origin?["words"].as_array()? {
        let (Some(word), Some(count), Some(of)) = (
            entry["word"].as_str(),
            entry["count"].as_f64(),
            entry["of"].as_f64(),
        ) else {
            continue;
        };
        if plain_text(word, 30).is_empty() || of <= 0.0 {
            continue;
        }
        if best.is_none_or(|top| count > top["count"].as_f64().unwrap_or(0.0)) {
            best = Some(entry);
        }
    }
    let best = best?;
    Some((
        plain_text(best["word"].as_str()?, 30),
        best["count"].as_f64()?,
        best["of"].as_f64()?,
        best["query"].as_str().map(str::to_string),
    ))
}

/// JavaScript's String(number) for the counts of an origin line.
fn number_text(value: f64) -> String {
    if value.fract() == 0.0 && value.abs() < 1e15 {
        format!("{}", value as i64)
    } else {
        value.to_string()
    }
}

/// `origin: "tower" in 11 of 15 titles about "keeper"; top: <title> 5.0M 188 s`, at most 200
/// characters (the top title cut to fit), or "" when kino found no origin word
/// (treatments.mjs originLine).
fn origin_line(origin: Option<&Value>) -> String {
    let Some((word, count, of, query)) = origin_word(origin) else {
        return String::new();
    };
    let origin = origin.unwrap_or(&Value::Null);
    let query = plain_text(
        query.as_deref().or(origin["query"].as_str()).unwrap_or(""),
        40,
    );
    let about = if query.is_empty() {
        String::new()
    } else {
        format!(" about \"{query}\"")
    };
    let head = format!(
        "origin: \"{word}\" in {} of {} titles{about}",
        number_text(count),
        number_text(of)
    );
    let top = origin["top"].as_array().and_then(|top| {
        top.iter().find(|entry| {
            entry["title"]
                .as_str()
                .is_some_and(|title| !plain_text(title, 10).is_empty())
        })
    });
    let Some(top) = top else {
        return head;
    };
    let views = top["views"].as_f64().filter(|v| v.is_finite() && *v > 0.0);
    let seconds = top["seconds"]
        .as_f64()
        .filter(|s| s.is_finite() && *s > 0.0);
    let views = views.map(|v| {
        if v >= 1e6 {
            format!("{:.1}M", crate::board::to_fixed1(v / 1e6))
        } else if v >= 1e3 {
            format!("{}K", (v / 1e3 + 0.5).floor())
        } else {
            format!("{}", (v + 0.5).floor())
        }
    });
    let seconds = seconds.map(|s| format!("{} s", (s + 0.5).floor()));
    let numbers = [views, seconds]
        .into_iter()
        .flatten()
        .collect::<Vec<_>>()
        .join(" ");
    let used = length(&head)
        + "; top: ".len()
        + if numbers.is_empty() {
            0
        } else {
            length(&numbers) + 1
        };
    let room = ORIGIN_LINE_MAX as i64 - used as i64;
    if room < 12 {
        return head;
    }
    let title = plain_text(top["title"].as_str().unwrap_or(""), room as usize);
    let numbers = if numbers.is_empty() {
        numbers
    } else {
        format!(" {numbers}")
    };
    format!("{head}; top: {title}{numbers}")
}

/// Where the dropped treatment's word came from (knownDropped's `from`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum KnownFrom {
    /// kino's origin search found the ask is known for it (state.origin).
    Origin,
    /// Only the dropped one names it of the person's own message.
    Ask,
}

/// The word that makes the dropped (most typical) treatment a 4th pick (treatments.mjs
/// knownDropped): the origin search's word (state.origin) when the dropped one names it, else
/// the first word of the person's message (`asks`) that it names and none of the 3 shown does;
/// or None.
pub(crate) fn known_dropped(
    treatments: &Value,
    origin: Option<&Value>,
    asks: &[String],
) -> Option<(String, KnownFrom)> {
    let entry = treatments["list"].get(treatments["dropped"].as_u64()? as usize)?;
    if let Some((word, ..)) = origin_word(origin)
        && names_word(entry, &word)
    {
        return Some((word, KnownFrom::Origin));
    }
    let shown: Vec<&Value> = treatments["shown"]
        .as_array()
        .map(|shown| {
            shown
                .iter()
                .filter_map(|index| treatments["list"].get(index.as_u64()? as usize))
                .collect()
        })
        .unwrap_or_default();
    for text in asks {
        for word in crate::deck_variant::plain_ask_words(text) {
            let keys: Vec<String> = crate::deck_variant::word_forms(&word)
                .into_iter()
                .filter(|form| form.len() >= 3)
                .collect();
            if keys.iter().any(|key| names_word(entry, key))
                && !keys
                    .iter()
                    .any(|key| shown.iter().any(|other| names_word(other, key)))
            {
                return Some((word, KnownFrom::Ask));
            }
        }
    }
    None
}

fn truthy(value: &Value) -> bool {
    match value {
        Value::Null | Value::Bool(false) => false,
        Value::String(text) => !text.is_empty(),
        _ => true,
    }
}

// "A. idea · who: tension → turn · ends on ending · type: type" (treatments.mjs entryLine); a list
// from before tension and turn: "A. idea · move (source) · rhythm".
fn entry_line(entry: &Value, label: &str) -> String {
    let text = |key: &str| match &entry[key] {
        Value::String(text) => text.clone(),
        Value::Null => "undefined".to_string(),
        other => other.to_string(),
    };
    if truthy(&entry["tension"]) && truthy(&entry["turn"]) {
        let who = if truthy(&entry["who"]) {
            format!("{}: ", text("who"))
        } else {
            String::new()
        };
        let end = if truthy(&entry["ending"]) {
            format!("ends on {}", text("ending"))
        } else {
            text("move")
        };
        let kind = if truthy(&entry["type"]) {
            format!(" \u{b7} type: {}", text("type"))
        } else {
            String::new()
        };
        return format!(
            "{label}. {} \u{b7} {who}{} \u{2192} {} \u{b7} {end}{kind}",
            text("idea"),
            text("tension"),
            text("turn")
        );
    }
    let source = if truthy(&entry["source"]) {
        format!(" ({})", text("source"))
    } else {
        String::new()
    };
    let rhythm = if entry["rhythm"].is_null() {
        format!("ends on {}", text("ending"))
    } else {
        text("rhythm")
    };
    format!(
        "{label}. {} \u{b7} {}{source} \u{b7} {rhythm}",
        text("idea"),
        text("move")
    )
}

/// The lines a stop's ask adds while the person has not picked (treatments.mjs pickLines): the
/// origin line when kino's origin search found a word (`origin`, state.origin), the 3 shown
/// treatments, and the dropped one when it names the origin word or only it names a word of
/// their message. None when they said "just start" (the agent picks) or one is picked.
pub(crate) fn pick_lines(brief: Option<&Value>, origin: Option<&Value>) -> Vec<String> {
    let Some(brief) = brief else {
        return Vec::new();
    };
    let treatments = &brief["treatments"];
    if !truthy(&treatments["list"]) || truthy(&treatments["picked"]) {
        return Vec::new();
    }
    let just_start = brief["noPlayback"]["reason"]
        .as_str()
        .is_some_and(|reason| reason.to_lowercase().contains("just start"));
    if just_start {
        return Vec::new();
    }
    let mut lines = vec!["Pick a direction (or say your own):".to_string()];
    let origin_said = origin_line(origin);
    if !origin_said.is_empty() {
        lines.push(origin_said);
    }
    if let Some(shown) = treatments["shown"].as_array() {
        for (position, index) in shown.iter().enumerate() {
            let entry = index
                .as_u64()
                .and_then(|index| treatments["list"].get(index as usize))
                .unwrap_or(&Value::Null);
            lines.push(entry_line(
                entry,
                LABELS.get(position).copied().unwrap_or(""),
            ));
        }
    }
    if let Some((word, from)) = known_dropped(treatments, origin, &ask_texts(brief)) {
        let dropped = treatments["dropped"].as_u64().unwrap_or(0) as usize;
        let why = match from {
            KnownFrom::Origin => format!("it is what this ask is known for (\"{word}\")"),
            KnownFrom::Ask => format!("only it has \"{word}\" from their message"),
        };
        lines.push(format!(
            "{} \u{b7} dropped as the most typical; {why}",
            entry_line(&treatments["list"][dropped], KNOWN_LABEL)
        ));
    }
    lines
}

/// The step after they liked none of the sketches.
pub(crate) const OTHER_STEP: &str = "they liked none of the sketches: write 5 other treatments (other ideas and moves), then show sketches of those";

/// The pick the agent makes itself: {pick, why}.
pub(crate) fn own_pick_input() -> Value {
    json!({ "action": "brief", "fields": { "treatments": { "pick": "<A, B or C>", "why": "<why a viewer would retell it>" } } })
}

/// The person left the pick to the agent: a brief log answer to the pick question says "your call".
pub(crate) fn pick_left_to_agent(brief: &Value) -> bool {
    pick_replies(brief)
        .iter()
        .any(|entry| leaves_it_to_you(entry["a"].as_str().unwrap_or("")))
}

fn pick_replies(brief: &Value) -> Vec<&Value> {
    brief["log"]
        .as_array()
        .map(|log| log.iter().filter(|e| e["q"] == PICK_QUESTION).collect())
        .unwrap_or_default()
}

/// The sketch round asked for these treatments (every option's idea a saved one), or None.
fn sketch_round<'a>(tries: Option<&'a Value>, treatments: &Value) -> Option<&'a Value> {
    let ideas: Vec<&Value> = treatments["list"]
        .as_array()
        .map(|list| list.iter().map(|entry| &entry["idea"]).collect())
        .unwrap_or_default();
    tries?.as_array()?.iter().rev().find(|round| {
        let options = round["options"].as_array();
        truthy_sketch(round)
            && options.is_some_and(|o| o.iter().any(|option| !option["treatment"].is_null()))
            && options.is_some_and(|o| {
                o.iter()
                    .all(|option| option["idea"].is_null() || ideas.contains(&&option["idea"]))
            })
    })
}

fn truthy_sketch(round: &Value) -> bool {
    !matches!(round["sketch"], Value::Null | Value::Bool(false))
}

/// Their last reply in words to the pick question since the newest sketch round was shown, or "".
fn chat_reply(tries: Option<&Value>, brief: &Value) -> String {
    let Some(shown) = tries
        .and_then(Value::as_array)
        .and_then(|rounds| rounds.iter().rev().find(|round| truthy_sketch(round)))
    else {
        return String::new();
    };
    let shown_at = shown["createdAt"].as_str().unwrap_or("");
    pick_replies(brief)
        .into_iter()
        .rev()
        .find(|entry| {
            let at = entry["at"].as_str().unwrap_or("");
            entry["a"].as_str().is_some_and(|a| !a.trim().is_empty())
                && (at.is_empty() || shown_at.is_empty() || at >= shown_at)
        })
        .and_then(|entry| entry["a"].as_str())
        .map(|a| a.trim().to_string())
        .unwrap_or_default()
}

/// The step while no treatment is picked, as the original's pickStep for a video no one watches
/// in the app: (step, notes input), or None when the pick is theirs to give. `own` is true under
/// "just start" or a pick left to the agent; `other` is the write call for "none of these".
pub(crate) fn pick_step(
    tries: Option<&Value>,
    brief: &Value,
    treatments: &Value,
    own: bool,
    other: &Value,
) -> Option<(String, Value)> {
    let own_pick = || ("pick a treatment, with why".to_string(), own_pick_input());
    if pick_left_to_agent(brief) {
        return Some(own_pick());
    }
    let round = sketch_round(tries, treatments);
    let said = chat_reply(tries, brief);
    let Some(round) = round else {
        return (!said.is_empty() || own).then(own_pick);
    };
    if round["status"] == "none" {
        let words = round["words"].as_str().filter(|w| !w.is_empty());
        let step = match words {
            Some(words) => format!("{OTHER_STEP}; their note: \"{words}\""),
            None => OTHER_STEP.to_string(),
        };
        return Some((step, other.clone()));
    }
    Some(own_pick())
}

/// Inputs used to auto-generate 2 to 3 distinct, Recall-steered sketch candidates.
#[derive(Debug, Clone)]
pub(crate) struct AutoSketchContext<'a> {
    pub ask: &'a str,
    pub project_id: &'a str,
    pub media_names: &'a [String],
    pub duration: f64,
    pub rhythm_marks: &'a [f64],
    pub recent_fonts: &'a HashSet<String>,
    pub recent_tags: &'a HashSet<String>,
    pub rejected_fonts: &'a HashSet<String>,
    pub rejected_moves: &'a HashSet<String>,
    pub rejected_tags: &'a HashSet<String>,
    pub count: usize,
}

/// Number of recent `HouseMemory` projects inspected for novelty repulsion (15 to 20 window).
pub(crate) const RECENT_HOUSE_RECALL_WINDOW: usize = 18;

/// Unrequested default font families never chosen automatically by grammar or sketch synthesis.
pub(crate) const BANNED_DEFAULT_FONTS: [&str; 3] = ["inter", "montserrat", "anton"];

/// One cinema-grade editorial directing grammar backed by a full [`DirectionDna`].
#[derive(Debug, Clone)]
pub(crate) struct EditorialGrammar {
    pub id: &'static str,
    pub name: &'static str,
    pub palette: &'static str,
    pub polarity: GradePolarity,
    pub display_font: &'static str,
    pub display_weight: f64,
    pub caption_font: &'static str,
    pub caption_weight: f64,
    pub move_name: &'static str,
    pub pacing: &'static str,
    pub narrative_form: &'static str,
    pub opening_device: &'static str,
    pub ending_device: &'static str,
    pub dominant_transition: TransitionKind,
    pub dominant_reveal: TypeRevealKind,
    pub device: &'static str,
    pub tags: &'static [&'static str],
    pub dna: DirectionDna,
}

/// Canonical IDs of the 8 diverse editorial directing grammars.
pub(crate) const EDITORIAL_GRAMMAR_IDS: [&str; 8] = [
    "daylight-editorial",
    "nocturnal-architecture",
    "swiss-kinetic-print",
    "cold-open-doc",
    "ui-as-cinema",
    "sound-led-montage",
    "tactile-cutout",
    "contrast-cut-teaser",
];

fn accent(offset: f32, dur: f32, rel_db: f32, label: &str) -> AccentDna {
    AccentDna {
        offset_from_cut_s: offset,
        dur_s: dur,
        rel_db,
        label: label.to_string(),
        clap_vec: Vec::new(),
    }
}

#[allow(clippy::too_many_arguments)]
fn act(
    role: ActRole,
    start_frac: f32,
    end_frac: f32,
    cuts_per_10s: f32,
    p10: f32,
    p50: f32,
    p90: f32,
    motion_energy: f32,
    graphic_ratio: f32,
    loudness_lufs: f32,
) -> ActDna {
    ActDna {
        role,
        start_frac,
        end_frac,
        cuts_per_10s,
        shot_len_p10: p10,
        shot_len_p50: p50,
        shot_len_p90: p90,
        motion_energy,
        graphic_ratio,
        loudness_lufs,
    }
}

fn moved(
    act_role: ActRole,
    beat_role: &str,
    shot_scale: ShotScale,
    camera_kind: CameraMoveKind,
    transition_kind: TransitionKind,
    type_reveal: TypeRevealKind,
    sfx_label: &str,
) -> ExtractedMove {
    ExtractedMove {
        act_role,
        beat_role: beat_role.to_string(),
        shot_scale,
        camera_kind,
        transition_kind,
        fx_tags: Vec::new(),
        type_reveal,
        sfx_label: sfx_label.to_string(),
    }
}

fn finalize_dna(mut dna: DirectionDna) -> DirectionDna {
    dna.version = REF_DNA_VERSION;
    dna.style_vec = DnaStyleVector::from_direction_dna(&dna);
    dna
}

/// Build all 8 genuinely distinct, cinema-grade editorial `DirectionDna` grammar archetypes.
///
/// Every preset uses open-foundry SIL OFL faces from `assets/foundry-fonts.json`, distinct
/// pacing arc topologies (so pairwise rhythm curves do not collapse), distinct Oklab grades
/// (6 of 8 non-dark worlds), and distinct opening/ending devices.
pub(crate) fn editorial_grammars() -> Vec<EditorialGrammar> {
    // 1. daylight-editorial: bright paper/linen world, serif+grotesque, L-cuts, crisp foley, slow-then-burst
    let g1_dna = finalize_dna(DirectionDna {
        pacing_ref: Some("grammar:daylight-editorial".into()),
        grade_ref: Some("grammar:daylight-editorial".into()),
        type_ref: Some("grammar:daylight-editorial".into()),
        sound_ref: Some("grammar:daylight-editorial".into()),
        arc: vec![
            act(
                ActRole::Intro,
                0.0,
                0.44,
                3.0,
                1.5,
                2.7,
                3.8,
                0.24,
                0.22,
                -15.5,
            ),
            act(
                ActRole::Build,
                0.44,
                0.72,
                6.8,
                0.72,
                1.25,
                2.0,
                0.46,
                0.26,
                -13.5,
            ),
            act(
                ActRole::Climax,
                0.72,
                1.0,
                12.2,
                0.40,
                0.56,
                1.15,
                0.74,
                0.30,
                -11.5,
            ),
        ],
        grade: GradeDna {
            shadows: OklabBand::new(0.22, 0.005, 0.012),
            midtones: OklabBand::new(0.72, 0.008, 0.022),
            highlights: OklabBand::new(0.95, 0.005, 0.018),
            chroma: 0.09,
            black_lift: 0.025,
            white_rolloff: 0.08,
            split_tone_hue_deg: 46.0,
            contrast_s: 0.38,
            softness: 0.06,
            halation: 0.06,
            grain: 0.09,
            polarity: GradePolarity::Light,
            per_act: Vec::new(),
        },
        typography: TypeDna {
            weight: 0.62,
            width: 0.52,
            slant: 0.0,
            corners: 0.28,
            contrast: 0.78,
            rough: 0.05,
            dots: 0.10,
            display_height_frac: 0.078,
            caption_height_frac: 0.036,
            lowercase_share: 0.78,
            anchor_zone: TypeAnchorZone::Left,
            backdrop_style: TypeBackdropStyle::Scrim,
            dominant_reveal: TypeRevealKind::Words,
            text_share: 0.34,
            hold_median_s: 1.55,
        },
        sound: SoundDna {
            bpm: 102.0,
            beat_lock_ratio: 0.58,
            beat_phase_ms: 0.0,
            jl_lead_ms: 80.0,
            jl_trail_ms: 420.0,
            dropout_before_drop: 0.0,
            integrated_lufs: -14.0,
            dynamic_range_lu: 9.2,
            accents: vec![
                accent(0.0, 0.28, -6.0, "paper click foley"),
                accent(0.0, 0.32, -5.0, "crisp shutter snap"),
            ],
        },
        transition_weights: BTreeMap::from([
            (TransitionKind::HardCut, 0.55),
            (TransitionKind::Dissolve, 0.28),
            (TransitionKind::MatchCut, 0.17),
        ]),
        camera_weights: BTreeMap::from([
            (CameraMoveKind::Static, 0.45),
            (CameraMoveKind::Push, 0.40),
            (CameraMoveKind::Pan, 0.15),
        ]),
        moves: vec![
            moved(
                ActRole::Intro,
                "establish",
                ShotScale::Ws,
                CameraMoveKind::Static,
                TransitionKind::HardCut,
                TypeRevealKind::Words,
                "paper click foley",
            ),
            moved(
                ActRole::Build,
                "detail",
                ShotScale::Mcu,
                CameraMoveKind::Push,
                TransitionKind::MatchCut,
                TypeRevealKind::Words,
                "crisp shutter snap",
            ),
            moved(
                ActRole::Climax,
                "burst",
                ShotScale::Cu,
                CameraMoveKind::Pan,
                TransitionKind::HardCut,
                TypeRevealKind::Words,
                "crisp shutter snap",
            ),
        ],
        narrative_form: "editorial-essay".into(),
        world_polarity: GradePolarity::Light,
        seed_id: "daylight-editorial".into(),
        ..DirectionDna::default()
    });

    // 2. nocturnal-architecture: darkroom + directional AgX halation, condensed display, whip-zoom/match-motion, early-mid drop then darkroom hold
    let g2_dna = finalize_dna(DirectionDna {
        pacing_ref: Some("grammar:nocturnal-architecture".into()),
        grade_ref: Some("grammar:nocturnal-architecture".into()),
        type_ref: Some("grammar:nocturnal-architecture".into()),
        sound_ref: Some("grammar:nocturnal-architecture".into()),
        arc: vec![
            act(
                ActRole::Intro,
                0.0,
                0.32,
                2.8,
                1.6,
                2.8,
                3.9,
                0.28,
                0.15,
                -15.0,
            ),
            act(
                ActRole::Drop,
                0.32,
                0.60,
                9.5,
                0.46,
                0.82,
                1.4,
                0.68,
                0.22,
                -11.2,
            ),
            act(
                ActRole::Breath,
                0.60,
                1.0,
                2.6,
                1.8,
                3.1,
                4.2,
                0.24,
                0.16,
                -14.2,
            ),
        ],
        grade: GradeDna {
            shadows: OklabBand::new(0.06, -0.018, -0.055),
            midtones: OklabBand::new(0.20, -0.016, -0.062),
            highlights: OklabBand::new(0.86, 0.020, 0.036),
            chroma: 0.08,
            black_lift: 0.03,
            white_rolloff: 0.14,
            split_tone_hue_deg: 220.0,
            contrast_s: 0.90,
            softness: 0.14,
            halation: 0.46,
            grain: 0.24,
            polarity: GradePolarity::Dark,
            per_act: Vec::new(),
        },
        typography: TypeDna {
            weight: 0.72,
            width: 0.22,
            slant: 0.0,
            corners: 0.76,
            contrast: 0.22,
            rough: 0.04,
            dots: 0.08,
            display_height_frac: 0.138,
            caption_height_frac: 0.032,
            lowercase_share: 0.18,
            anchor_zone: TypeAnchorZone::Center,
            backdrop_style: TypeBackdropStyle::None,
            dominant_reveal: TypeRevealKind::Clip,
            text_share: 0.22,
            hold_median_s: 1.50,
        },
        sound: SoundDna {
            bpm: 92.0,
            beat_lock_ratio: 0.56,
            beat_phase_ms: -15.0,
            jl_lead_ms: 140.0,
            jl_trail_ms: 280.0,
            dropout_before_drop: 0.32,
            integrated_lufs: -12.4,
            dynamic_range_lu: 9.2,
            accents: vec![
                accent(0.0, 0.55, -2.5, "deep sub impact boom"),
                accent(-0.25, 0.45, -4.0, "dark cinematic riser swell"),
            ],
        },
        transition_weights: BTreeMap::from([
            (TransitionKind::ZoomThrough, 0.44),
            (TransitionKind::MatchCut, 0.32),
            (TransitionKind::HardCut, 0.24),
        ]),
        camera_weights: BTreeMap::from([
            (CameraMoveKind::Static, 0.45),
            (CameraMoveKind::Push, 0.35),
            (CameraMoveKind::Whip, 0.20),
        ]),
        moves: vec![
            moved(
                ActRole::Intro,
                "silhouette",
                ShotScale::Ws,
                CameraMoveKind::Push,
                TransitionKind::ZoomThrough,
                TypeRevealKind::Clip,
                "dark cinematic riser swell",
            ),
            moved(
                ActRole::Drop,
                "plunge",
                ShotScale::Ecu,
                CameraMoveKind::Whip,
                TransitionKind::MatchCut,
                TypeRevealKind::Clip,
                "deep sub impact boom",
            ),
            moved(
                ActRole::Breath,
                "monolith",
                ShotScale::Ms,
                CameraMoveKind::Push,
                TransitionKind::ZoomThrough,
                TypeRevealKind::Clip,
                "deep sub impact boom",
            ),
        ],
        narrative_form: "architectural-reveal".into(),
        world_polarity: GradePolarity::Dark,
        seed_id: "nocturnal-architecture".into(),
        ..DirectionDna::default()
    });

    // 3. swiss-kinetic-print: high-contrast cream/cobalt/vermilion poster grid, geometric grotesque, per-letter reveals, U-shaped burst-breath-snap arc
    let g3_dna = finalize_dna(DirectionDna {
        pacing_ref: Some("grammar:swiss-kinetic-print".into()),
        grade_ref: Some("grammar:swiss-kinetic-print".into()),
        type_ref: Some("grammar:swiss-kinetic-print".into()),
        sound_ref: Some("grammar:swiss-kinetic-print".into()),
        arc: vec![
            act(
                ActRole::Climax,
                0.0,
                0.34,
                13.5,
                0.38,
                0.50,
                0.92,
                0.78,
                0.46,
                -11.2,
            ),
            act(
                ActRole::Breath,
                0.34,
                0.68,
                3.6,
                1.35,
                2.45,
                3.4,
                0.22,
                0.36,
                -14.2,
            ),
            act(
                ActRole::Build,
                0.68,
                1.0,
                10.5,
                0.44,
                0.72,
                1.3,
                0.66,
                0.42,
                -11.8,
            ),
        ],
        grade: GradeDna {
            shadows: OklabBand::new(0.16, 0.04, -0.09),
            midtones: OklabBand::new(0.60, 0.11, 0.08),
            highlights: OklabBand::new(0.96, 0.004, 0.015),
            chroma: 0.24,
            black_lift: 0.01,
            white_rolloff: 0.05,
            split_tone_hue_deg: 245.0,
            contrast_s: 0.72,
            softness: 0.02,
            halation: 0.03,
            grain: 0.06,
            polarity: GradePolarity::Light,
            per_act: Vec::new(),
        },
        typography: TypeDna {
            weight: 0.86,
            width: 0.66,
            slant: 0.0,
            corners: 0.85,
            contrast: 0.14,
            rough: 0.02,
            dots: 0.05,
            display_height_frac: 0.145,
            caption_height_frac: 0.034,
            lowercase_share: 0.25,
            anchor_zone: TypeAnchorZone::Top,
            backdrop_style: TypeBackdropStyle::Card,
            dominant_reveal: TypeRevealKind::Letters,
            text_share: 0.44,
            hold_median_s: 1.35,
        },
        sound: SoundDna {
            bpm: 128.0,
            beat_lock_ratio: 0.90,
            beat_phase_ms: 0.0,
            jl_lead_ms: 0.0,
            jl_trail_ms: 60.0,
            dropout_before_drop: 0.22,
            integrated_lufs: -12.0,
            dynamic_range_lu: 6.5,
            accents: vec![
                accent(0.0, 0.20, -3.5, "tight percussive snap hit"),
                accent(0.0, 0.18, -5.0, "dry wooden rim click"),
            ],
        },
        transition_weights: BTreeMap::from([
            (TransitionKind::HardCut, 0.78),
            (TransitionKind::CutInMotion, 0.22),
        ]),
        camera_weights: BTreeMap::from([
            (CameraMoveKind::Static, 0.65),
            (CameraMoveKind::Pan, 0.20),
            (CameraMoveKind::Push, 0.15),
        ]),
        moves: vec![
            moved(
                ActRole::Climax,
                "grid-strike",
                ShotScale::Graphic,
                CameraMoveKind::Static,
                TransitionKind::HardCut,
                TypeRevealKind::Letters,
                "tight percussive snap hit",
            ),
            moved(
                ActRole::Breath,
                "poster-hold",
                ShotScale::Ui,
                CameraMoveKind::Pan,
                TransitionKind::HardCut,
                TypeRevealKind::Letters,
                "dry wooden rim click",
            ),
            moved(
                ActRole::Build,
                "index-snap",
                ShotScale::Ms,
                CameraMoveKind::Static,
                TransitionKind::CutInMotion,
                TypeRevealKind::Letters,
                "tight percussive snap hit",
            ),
        ],
        narrative_form: "swiss-poster-grid".into(),
        world_polarity: GradePolarity::Light,
        seed_id: "swiss-kinetic-print".into(),
        ..DirectionDna::default()
    });

    // 4. cold-open-doc: footage-first voice/natural-sound lead, minimal lower-third editorial type, organic grain, J-cuts, center-bell arc
    let g4_dna = finalize_dna(DirectionDna {
        pacing_ref: Some("grammar:cold-open-doc".into()),
        grade_ref: Some("grammar:cold-open-doc".into()),
        type_ref: Some("grammar:cold-open-doc".into()),
        sound_ref: Some("grammar:cold-open-doc".into()),
        arc: vec![
            act(
                ActRole::Intro,
                0.0,
                0.38,
                2.8,
                1.5,
                3.0,
                4.1,
                0.28,
                0.10,
                -16.2,
            ),
            act(
                ActRole::Turn,
                0.38,
                0.66,
                9.2,
                0.48,
                0.92,
                1.55,
                0.56,
                0.14,
                -14.0,
            ),
            act(
                ActRole::Outro,
                0.66,
                1.0,
                3.0,
                1.5,
                2.85,
                3.9,
                0.24,
                0.12,
                -16.0,
            ),
        ],
        grade: GradeDna {
            shadows: OklabBand::new(0.16, 0.004, 0.010),
            midtones: OklabBand::new(0.50, 0.008, 0.014),
            highlights: OklabBand::new(0.90, 0.006, 0.016),
            chroma: 0.11,
            black_lift: 0.045,
            white_rolloff: 0.11,
            split_tone_hue_deg: 55.0,
            contrast_s: 0.42,
            softness: 0.10,
            halation: 0.10,
            grain: 0.24,
            polarity: GradePolarity::Neutral,
            per_act: Vec::new(),
        },
        typography: TypeDna {
            weight: 0.48,
            width: 0.62,
            slant: 0.0,
            corners: 0.62,
            contrast: 0.16,
            rough: 0.04,
            dots: 0.06,
            display_height_frac: 0.082,
            caption_height_frac: 0.032,
            lowercase_share: 0.84,
            anchor_zone: TypeAnchorZone::Bottom,
            backdrop_style: TypeBackdropStyle::Scrim,
            dominant_reveal: TypeRevealKind::Slides,
            text_share: 0.20,
            hold_median_s: 1.65,
        },
        sound: SoundDna {
            bpm: 92.0,
            beat_lock_ratio: 0.35,
            beat_phase_ms: 0.0,
            jl_lead_ms: 480.0,
            jl_trail_ms: 160.0,
            dropout_before_drop: 0.0,
            integrated_lufs: -15.5,
            dynamic_range_lu: 10.8,
            accents: vec![
                accent(0.0, 0.30, -8.5, "natural room foley click"),
                accent(0.0, 0.35, -9.0, "soft cloth brush"),
            ],
        },
        transition_weights: BTreeMap::from([
            (TransitionKind::HardCut, 0.72),
            (TransitionKind::Dissolve, 0.18),
            (TransitionKind::CutInMotion, 0.10),
        ]),
        camera_weights: BTreeMap::from([
            (CameraMoveKind::Handheld, 0.55),
            (CameraMoveKind::Static, 0.30),
            (CameraMoveKind::Pull, 0.15),
        ]),
        moves: vec![
            moved(
                ActRole::Intro,
                "cold-open",
                ShotScale::Cu,
                CameraMoveKind::Handheld,
                TransitionKind::HardCut,
                TypeRevealKind::Slides,
                "natural room foley click",
            ),
            moved(
                ActRole::Turn,
                "observe",
                ShotScale::Ms,
                CameraMoveKind::Handheld,
                TransitionKind::CutInMotion,
                TypeRevealKind::Slides,
                "soft cloth brush",
            ),
            moved(
                ActRole::Outro,
                "linger",
                ShotScale::Ws,
                CameraMoveKind::Pull,
                TransitionKind::Dissolve,
                TypeRevealKind::Slides,
                "natural room foley click",
            ),
        ],
        narrative_form: "observational-doc".into(),
        world_polarity: GradePolarity::Neutral,
        seed_id: "cold-open-doc".into(),
        ..DirectionDna::default()
    });

    // 5. ui-as-cinema: full-bleed macro push-through on real UI with chromatic/sage backdrop, match-motion + film-burn, bookend peaks arc
    let g5_dna = finalize_dna(DirectionDna {
        pacing_ref: Some("grammar:ui-as-cinema".into()),
        grade_ref: Some("grammar:ui-as-cinema".into()),
        type_ref: Some("grammar:ui-as-cinema".into()),
        sound_ref: Some("grammar:ui-as-cinema".into()),
        arc: vec![
            act(
                ActRole::Drop,
                0.0,
                0.26,
                12.8,
                0.38,
                0.52,
                0.90,
                0.80,
                0.30,
                -12.2,
            ),
            act(
                ActRole::Build,
                0.26,
                0.70,
                5.2,
                0.95,
                1.75,
                2.6,
                0.52,
                0.28,
                -13.0,
            ),
            act(
                ActRole::Climax,
                0.70,
                1.0,
                11.8,
                0.40,
                0.58,
                1.1,
                0.84,
                0.32,
                -11.4,
            ),
        ],
        grade: GradeDna {
            shadows: OklabBand::new(0.28, -0.085, 0.055),
            midtones: OklabBand::new(0.74, -0.115, 0.085),
            highlights: OklabBand::new(0.94, -0.018, 0.024),
            chroma: 0.22,
            black_lift: 0.015,
            white_rolloff: 0.07,
            split_tone_hue_deg: 138.0,
            contrast_s: 0.40,
            softness: 0.03,
            halation: 0.05,
            grain: 0.03,
            polarity: GradePolarity::Chromatic,
            per_act: Vec::new(),
        },
        typography: TypeDna {
            weight: 0.44,
            width: 0.92,
            slant: 0.0,
            corners: 0.72,
            contrast: 0.28,
            rough: 0.02,
            dots: 0.05,
            display_height_frac: 0.092,
            caption_height_frac: 0.033,
            lowercase_share: 0.60,
            anchor_zone: TypeAnchorZone::Edge,
            backdrop_style: TypeBackdropStyle::Cutout,
            dominant_reveal: TypeRevealKind::Grows,
            text_share: 0.28,
            hold_median_s: 1.45,
        },
        sound: SoundDna {
            bpm: 104.0,
            beat_lock_ratio: 0.54,
            beat_phase_ms: -10.0,
            jl_lead_ms: 120.0,
            jl_trail_ms: 180.0,
            dropout_before_drop: 0.14,
            integrated_lufs: -13.0,
            dynamic_range_lu: 8.2,
            accents: vec![
                accent(0.0, 0.22, -4.5, "mechanical key click tactile"),
                accent(-0.10, 0.38, -4.0, "warm analog whoosh"),
            ],
        },
        transition_weights: BTreeMap::from([
            (TransitionKind::MatchCut, 0.45),
            (TransitionKind::Flash, 0.30),
            (TransitionKind::CutInMotion, 0.25),
        ]),
        camera_weights: BTreeMap::from([
            (CameraMoveKind::Static, 0.35),
            (CameraMoveKind::Push, 0.40),
            (CameraMoveKind::SpeedRamp, 0.25),
        ]),
        moves: vec![
            moved(
                ActRole::Drop,
                "macro-dive",
                ShotScale::Ui,
                CameraMoveKind::Push,
                TransitionKind::MatchCut,
                TypeRevealKind::Grows,
                "mechanical key click tactile",
            ),
            moved(
                ActRole::Build,
                "workflow",
                ShotScale::Ecu,
                CameraMoveKind::SpeedRamp,
                TransitionKind::Flash,
                TypeRevealKind::Grows,
                "warm analog whoosh",
            ),
            moved(
                ActRole::Climax,
                "mark",
                ShotScale::Ui,
                CameraMoveKind::Pan,
                TransitionKind::MatchCut,
                TypeRevealKind::Grows,
                "mechanical key click tactile",
            ),
        ],
        narrative_form: "macro-ui-cinema".into(),
        world_polarity: GradePolarity::Chromatic,
        seed_id: "ui-as-cinema".into(),
        ..DirectionDna::default()
    });

    // 6. sound-led-montage: accelerating phrase-varied beat cuts + pre-drop silence dropout, optical whip-pan + spin, monotonic accelerating arc
    let g6_dna = finalize_dna(DirectionDna {
        pacing_ref: Some("grammar:sound-led-montage".into()),
        grade_ref: Some("grammar:sound-led-montage".into()),
        type_ref: Some("grammar:sound-led-montage".into()),
        sound_ref: Some("grammar:sound-led-montage".into()),
        arc: vec![
            act(
                ActRole::Intro,
                0.0,
                0.26,
                3.6,
                1.35,
                2.4,
                3.3,
                0.36,
                0.22,
                -14.0,
            ),
            act(
                ActRole::Build,
                0.26,
                0.56,
                8.8,
                0.55,
                1.05,
                1.65,
                0.68,
                0.28,
                -11.8,
            ),
            act(
                ActRole::Drop,
                0.56,
                0.84,
                15.0,
                0.38,
                0.46,
                0.82,
                0.95,
                0.34,
                -9.8,
            ),
            act(
                ActRole::Climax,
                0.84,
                1.0,
                16.0,
                0.38,
                0.42,
                0.72,
                0.96,
                0.36,
                -9.6,
            ),
        ],
        grade: GradeDna {
            shadows: OklabBand::new(0.10, 0.045, -0.085),
            midtones: OklabBand::new(0.36, 0.075, -0.115),
            highlights: OklabBand::new(0.90, 0.025, -0.040),
            chroma: 0.28,
            black_lift: 0.02,
            white_rolloff: 0.09,
            split_tone_hue_deg: 295.0,
            contrast_s: 0.74,
            softness: 0.03,
            halation: 0.18,
            grain: 0.12,
            polarity: GradePolarity::Dark,
            per_act: Vec::new(),
        },
        typography: TypeDna {
            weight: 0.92,
            width: 0.92,
            slant: 0.0,
            corners: 0.78,
            contrast: 0.16,
            rough: 0.06,
            dots: 0.06,
            display_height_frac: 0.135,
            caption_height_frac: 0.032,
            lowercase_share: 0.12,
            anchor_zone: TypeAnchorZone::Center,
            backdrop_style: TypeBackdropStyle::Cutout,
            dominant_reveal: TypeRevealKind::Words,
            text_share: 0.42,
            hold_median_s: 1.30,
        },
        sound: SoundDna {
            bpm: 138.0,
            beat_lock_ratio: 0.96,
            beat_phase_ms: -20.0,
            jl_lead_ms: 0.0,
            jl_trail_ms: 100.0,
            dropout_before_drop: 0.45,
            integrated_lufs: -10.8,
            dynamic_range_lu: 6.8,
            accents: vec![
                accent(-0.08, 0.35, -2.5, "fast optical whip whoosh"),
                accent(0.0, 0.48, -2.0, "punchy drop impact sub"),
                accent(-0.32, 0.42, -3.5, "riser build swell"),
            ],
        },
        transition_weights: BTreeMap::from([
            (TransitionKind::WhipPan, 0.52),
            (TransitionKind::ZoomThrough, 0.28),
            (TransitionKind::HardCut, 0.20),
        ]),
        camera_weights: BTreeMap::from([
            (CameraMoveKind::Whip, 0.45),
            (CameraMoveKind::SpeedRamp, 0.35),
            (CameraMoveKind::Push, 0.20),
        ]),
        moves: vec![
            moved(
                ActRole::Intro,
                "pulse",
                ShotScale::Ws,
                CameraMoveKind::Push,
                TransitionKind::HardCut,
                TypeRevealKind::Words,
                "riser build swell",
            ),
            moved(
                ActRole::Build,
                "accel",
                ShotScale::Ms,
                CameraMoveKind::SpeedRamp,
                TransitionKind::WhipPan,
                TypeRevealKind::Words,
                "fast optical whip whoosh",
            ),
            moved(
                ActRole::Drop,
                "montage",
                ShotScale::Cu,
                CameraMoveKind::Whip,
                TransitionKind::WhipPan,
                TypeRevealKind::Words,
                "punchy drop impact sub",
            ),
        ],
        narrative_form: "beat-accelerated-montage".into(),
        world_polarity: GradePolarity::Dark,
        seed_id: "sound-led-montage".into(),
        ..DirectionDna::default()
    });

    // 7. tactile-cutout: warm sand/terracotta editorial palette, bold display + tracked mono captions, subject-matte/diamond GPU wipes, decelerating flipbook-to-hold arc
    let g7_dna = finalize_dna(DirectionDna {
        pacing_ref: Some("grammar:tactile-cutout".into()),
        grade_ref: Some("grammar:tactile-cutout".into()),
        type_ref: Some("grammar:tactile-cutout".into()),
        sound_ref: Some("grammar:tactile-cutout".into()),
        arc: vec![
            act(
                ActRole::Climax,
                0.0,
                0.32,
                9.2,
                0.42,
                0.65,
                1.10,
                0.56,
                0.52,
                -12.5,
            ),
            act(
                ActRole::Build,
                0.32,
                0.62,
                5.2,
                0.85,
                1.55,
                2.30,
                0.38,
                0.46,
                -13.5,
            ),
            act(
                ActRole::Breath,
                0.62,
                1.0,
                2.6,
                1.65,
                3.10,
                4.20,
                0.18,
                0.40,
                -15.2,
            ),
        ],
        grade: GradeDna {
            shadows: OklabBand::new(0.28, 0.110, 0.085),
            midtones: OklabBand::new(0.66, 0.145, 0.115),
            highlights: OklabBand::new(0.94, 0.025, 0.048),
            chroma: 0.28,
            black_lift: 0.04,
            white_rolloff: 0.09,
            split_tone_hue_deg: 24.0,
            contrast_s: 0.48,
            softness: 0.08,
            halation: 0.10,
            grain: 0.26,
            polarity: GradePolarity::Chromatic,
            per_act: Vec::new(),
        },
        typography: TypeDna {
            weight: 0.86,
            width: 0.68,
            slant: 0.0,
            corners: 0.36,
            contrast: 0.80,
            rough: 0.18,
            dots: 0.14,
            display_height_frac: 0.142,
            caption_height_frac: 0.030,
            lowercase_share: 0.58,
            anchor_zone: TypeAnchorZone::Right,
            backdrop_style: TypeBackdropStyle::Card,
            dominant_reveal: TypeRevealKind::Slides,
            text_share: 0.44,
            hold_median_s: 1.50,
        },
        sound: SoundDna {
            bpm: 96.0,
            beat_lock_ratio: 0.46,
            beat_phase_ms: 0.0,
            jl_lead_ms: 180.0,
            jl_trail_ms: 260.0,
            dropout_before_drop: 0.0,
            integrated_lufs: -13.6,
            dynamic_range_lu: 9.0,
            accents: vec![
                accent(0.0, 0.26, -5.0, "tactile paper tear foley"),
                accent(0.0, 0.22, -5.5, "analog camera shutter click"),
            ],
        },
        transition_weights: BTreeMap::from([
            (TransitionKind::MaskWipe, 0.72),
            (TransitionKind::HardCut, 0.18),
            (TransitionKind::CutInMotion, 0.10),
        ]),
        camera_weights: BTreeMap::from([
            (CameraMoveKind::Static, 0.55),
            (CameraMoveKind::Pull, 0.25),
            (CameraMoveKind::Pan, 0.20),
        ]),
        moves: vec![
            moved(
                ActRole::Climax,
                "matte-flip",
                ShotScale::Cu,
                CameraMoveKind::Static,
                TransitionKind::MaskWipe,
                TypeRevealKind::Slides,
                "tactile paper tear foley",
            ),
            moved(
                ActRole::Build,
                "cutout",
                ShotScale::Mcu,
                CameraMoveKind::Pan,
                TransitionKind::MaskWipe,
                TypeRevealKind::Slides,
                "analog camera shutter click",
            ),
            moved(
                ActRole::Breath,
                "colophon",
                ShotScale::Ws,
                CameraMoveKind::Pull,
                TransitionKind::HardCut,
                TypeRevealKind::Slides,
                "tactile paper tear foley",
            ),
        ],
        narrative_form: "tactile-collage".into(),
        world_polarity: GradePolarity::Chromatic,
        seed_id: "tactile-cutout".into(),
        ..DirectionDna::default()
    });

    // 8. contrast-cut-teaser: alternating bright/dark tonal acts, WS->ECU shifts, dip-black + flash + MatchCut, sawtooth double-peak arc
    let g8_dna = finalize_dna(DirectionDna {
        pacing_ref: Some("grammar:contrast-cut-teaser".into()),
        grade_ref: Some("grammar:contrast-cut-teaser".into()),
        type_ref: Some("grammar:contrast-cut-teaser".into()),
        sound_ref: Some("grammar:contrast-cut-teaser".into()),
        arc: vec![
            act(
                ActRole::Breath,
                0.0,
                0.20,
                3.8,
                1.3,
                2.3,
                3.1,
                0.30,
                0.20,
                -14.5,
            ),
            act(
                ActRole::Climax,
                0.20,
                0.44,
                14.0,
                0.38,
                0.48,
                0.85,
                0.88,
                0.30,
                -10.5,
            ),
            act(
                ActRole::Breath,
                0.44,
                0.66,
                3.6,
                1.35,
                2.4,
                3.2,
                0.28,
                0.18,
                -14.8,
            ),
            act(
                ActRole::Drop,
                0.66,
                0.88,
                13.5,
                0.38,
                0.50,
                0.88,
                0.90,
                0.32,
                -10.2,
            ),
            act(
                ActRole::Outro,
                0.88,
                1.0,
                4.2,
                1.1,
                1.9,
                2.6,
                0.34,
                0.26,
                -13.2,
            ),
        ],
        grade: GradeDna {
            shadows: OklabBand::new(0.14, -0.010, -0.008),
            midtones: OklabBand::new(0.56, -0.015, 0.010),
            highlights: OklabBand::new(0.95, 0.006, 0.012),
            chroma: 0.13,
            black_lift: 0.015,
            white_rolloff: 0.08,
            split_tone_hue_deg: 200.0,
            contrast_s: 0.82,
            softness: 0.05,
            halation: 0.26,
            grain: 0.12,
            polarity: GradePolarity::Neutral,
            per_act: vec![
                GradeActTint {
                    role: ActRole::Breath,
                    shadows: OklabBand::new(0.24, 0.004, 0.010),
                    midtones: OklabBand::new(0.76, 0.006, 0.012),
                    highlights: OklabBand::new(0.96, 0.004, 0.010),
                    chroma: 0.08,
                    contrast_s: 0.45,
                },
                GradeActTint {
                    role: ActRole::Climax,
                    shadows: OklabBand::new(0.08, -0.014, -0.022),
                    midtones: OklabBand::new(0.30, -0.010, -0.016),
                    highlights: OklabBand::new(0.92, 0.016, 0.024),
                    chroma: 0.18,
                    contrast_s: 0.88,
                },
                GradeActTint {
                    role: ActRole::Drop,
                    shadows: OklabBand::new(0.10, -0.012, -0.020),
                    midtones: OklabBand::new(0.34, -0.008, -0.014),
                    highlights: OklabBand::new(0.94, 0.012, 0.020),
                    chroma: 0.16,
                    contrast_s: 0.86,
                },
            ],
        },
        typography: TypeDna {
            weight: 0.68,
            width: 0.82,
            slant: 0.0,
            corners: 0.24,
            contrast: 0.84,
            rough: 0.06,
            dots: 0.09,
            display_height_frac: 0.140,
            caption_height_frac: 0.034,
            lowercase_share: 0.35,
            anchor_zone: TypeAnchorZone::Center,
            backdrop_style: TypeBackdropStyle::Scrim,
            dominant_reveal: TypeRevealKind::Whole,
            text_share: 0.32,
            hold_median_s: 1.45,
        },
        sound: SoundDna {
            bpm: 118.0,
            beat_lock_ratio: 0.78,
            beat_phase_ms: -10.0,
            jl_lead_ms: 160.0,
            jl_trail_ms: 220.0,
            dropout_before_drop: 0.35,
            integrated_lufs: -11.5,
            dynamic_range_lu: 9.8,
            accents: vec![
                accent(-0.24, 0.44, -3.5, "dramatic swell riser"),
                accent(0.0, 0.32, -2.5, "crisp flash impact"),
                accent(0.0, 0.50, -3.0, "sub tail boom"),
            ],
        },
        transition_weights: BTreeMap::from([
            (TransitionKind::DipBlack, 0.38),
            (TransitionKind::Flash, 0.32),
            (TransitionKind::MatchCut, 0.30),
        ]),
        camera_weights: BTreeMap::from([
            (CameraMoveKind::SpeedRamp, 0.40),
            (CameraMoveKind::Pull, 0.35),
            (CameraMoveKind::Push, 0.25),
        ]),
        moves: vec![
            moved(
                ActRole::Breath,
                "wide-breath",
                ShotScale::Ws,
                CameraMoveKind::Pull,
                TransitionKind::DipBlack,
                TypeRevealKind::Whole,
                "dramatic swell riser",
            ),
            moved(
                ActRole::Climax,
                "ecu-shock",
                ShotScale::Ecu,
                CameraMoveKind::SpeedRamp,
                TransitionKind::Flash,
                TypeRevealKind::Whole,
                "crisp flash impact",
            ),
            moved(
                ActRole::Drop,
                "match-surge",
                ShotScale::Cu,
                CameraMoveKind::Push,
                TransitionKind::MatchCut,
                TypeRevealKind::Whole,
                "sub tail boom",
            ),
        ],
        narrative_form: "contrast-act-teaser".into(),
        world_polarity: GradePolarity::Neutral,
        seed_id: "contrast-cut-teaser".into(),
        ..DirectionDna::default()
    });

    vec![
        EditorialGrammar {
            id: "daylight-editorial",
            name: "Daylight Editorial",
            palette: "linen-paper",
            polarity: GradePolarity::Light,
            display_font: "Mazius Display",
            display_weight: 700.0,
            caption_font: "Absans",
            caption_weight: 400.0,
            move_name: "l-cut-editorial",
            pacing: "slow-then-burst",
            narrative_form: "editorial-essay",
            opening_device: "quiet-linen-pullquote",
            ending_device: "serif-colophon-hold",
            dominant_transition: TransitionKind::Dissolve,
            dominant_reveal: TypeRevealKind::Words,
            device: "bright paper/linen world with serif+grotesque, L-cuts, and crisp foley",
            tags: &["daylight", "paper", "linen", "editorial", "serif", "l-cut"],
            dna: g1_dna,
        },
        EditorialGrammar {
            id: "nocturnal-architecture",
            name: "Nocturnal Architecture",
            palette: "nocturnal-agx",
            polarity: GradePolarity::Dark,
            display_font: "Commune Nuit Debout",
            display_weight: 400.0,
            caption_font: "Ronzino",
            caption_weight: 400.0,
            move_name: "whip-zoom",
            pacing: "early-drop-then-hold",
            narrative_form: "architectural-reveal",
            opening_device: "nocturnal-silhouette-push",
            ending_device: "halation-monolith-lockup",
            dominant_transition: TransitionKind::ZoomThrough,
            dominant_reveal: TypeRevealKind::Clip,
            device: "high-contrast darkroom with directional AgX halation, whip-zoom, and deep sub",
            tags: &[
                "nocturnal",
                "darkroom",
                "halation",
                "condensed",
                "whip-zoom",
            ],
            dna: g2_dna,
        },
        EditorialGrammar {
            id: "swiss-kinetic-print",
            name: "Swiss Kinetic Print",
            palette: "swiss-cream-cobalt",
            polarity: GradePolarity::Light,
            display_font: "Ribes",
            display_weight: 900.0,
            caption_font: "Commit Mono",
            caption_weight: 400.0,
            move_name: "kinetic-letter-grid",
            pacing: "burst-breath-snap",
            narrative_form: "swiss-poster-grid",
            opening_device: "kinetic-type-grid-strike",
            ending_device: "poster-index-stamp",
            dominant_transition: TransitionKind::HardCut,
            dominant_reveal: TypeRevealKind::Letters,
            device: "cream/cobalt/vermilion poster grid with per-letter hard cuts and percussive hits",
            tags: &[
                "swiss",
                "poster",
                "cobalt",
                "vermilion",
                "letters",
                "percussive",
            ],
            dna: g3_dna,
        },
        EditorialGrammar {
            id: "cold-open-doc",
            name: "Cold-Open Doc",
            palette: "natural-film",
            polarity: GradePolarity::Neutral,
            display_font: "Apfel Grotezk",
            display_weight: 700.0,
            caption_font: "Necto Mono",
            caption_weight: 400.0,
            move_name: "j-cut-breath",
            pacing: "cold-open-center-turn",
            narrative_form: "observational-doc",
            opening_device: "cold-open-voice-footage",
            ending_device: "ambient-cut-to-quiet",
            dominant_transition: TransitionKind::CutInMotion,
            dominant_reveal: TypeRevealKind::Slides,
            device: "footage-first voice lead, minimal lower-third type, organic grain, and J-cuts",
            tags: &[
                "documentary",
                "cold-open",
                "grain",
                "j-cut",
                "handheld",
                "natural",
            ],
            dna: g4_dna,
        },
        EditorialGrammar {
            id: "ui-as-cinema",
            name: "UI as Cinema",
            palette: "chromatic-sage",
            polarity: GradePolarity::Chromatic,
            display_font: "Sporting Grotesque",
            display_weight: 700.0,
            caption_font: "Absans",
            caption_weight: 400.0,
            move_name: "macro-match-motion",
            pacing: "bookend-macro-peaks",
            narrative_form: "macro-ui-cinema",
            opening_device: "full-bleed-macro-dive",
            ending_device: "chromatic-product-mark",
            dominant_transition: TransitionKind::MatchCut,
            dominant_reveal: TypeRevealKind::Grows,
            device: "full-bleed macro push-through on real UI with sage tint, match-motion, and film-burn",
            tags: &[
                "ui",
                "macro",
                "sage",
                "chromatic",
                "match-motion",
                "film-burn",
            ],
            dna: g5_dna,
        },
        EditorialGrammar {
            id: "sound-led-montage",
            name: "Sound-Led Montage",
            palette: "velvet-amber",
            polarity: GradePolarity::Dark,
            display_font: "Mattone",
            display_weight: 700.0,
            caption_font: "Departure Mono",
            caption_weight: 400.0,
            move_name: "optical-whip-spin",
            pacing: "accelerating-beat-drop",
            narrative_form: "beat-accelerated-montage",
            opening_device: "pulse-sync-cold-hit",
            ending_device: "drop-snap-end-tag",
            dominant_transition: TransitionKind::WhipPan,
            dominant_reveal: TypeRevealKind::Words,
            device: "accelerating phrase-varied beat cuts with pre-drop silence dropout and whip-pan",
            tags: &[
                "montage",
                "beat-cut",
                "dropout",
                "whip",
                "whip-pan",
                "accelerating",
            ],
            dna: g6_dna,
        },
        EditorialGrammar {
            id: "tactile-cutout",
            name: "Tactile Cutout",
            palette: "sand-terracotta",
            polarity: GradePolarity::Chromatic,
            display_font: "Coconat",
            display_weight: 900.0,
            caption_font: "Courrrier",
            caption_weight: 400.0,
            move_name: "subject-matte-wipe",
            pacing: "decelerating-flipbook",
            narrative_form: "tactile-collage",
            opening_device: "terracotta-matte-wipe",
            ending_device: "tracked-mono-colophon",
            dominant_transition: TransitionKind::MaskWipe,
            dominant_reveal: TypeRevealKind::Slides,
            device: "warm sand/terracotta palette with bold display, tracked mono, and matte GPU wipes",
            tags: &[
                "tactile",
                "terracotta",
                "sand",
                "matte-wipe",
                "cutout",
                "foley",
            ],
            dna: g7_dna,
        },
        EditorialGrammar {
            id: "contrast-cut-teaser",
            name: "Contrast-Cut Teaser",
            palette: "chiaroscuro-split",
            polarity: GradePolarity::Neutral,
            display_font: "Sprat",
            display_weight: 700.0,
            caption_font: "Format 1452",
            caption_weight: 400.0,
            move_name: "dip-flash-scale-shift",
            pacing: "sawtooth-contrast-acts",
            narrative_form: "contrast-act-teaser",
            opening_device: "ws-to-ecu-dip-black",
            ending_device: "stark-contrast-flash-end",
            dominant_transition: TransitionKind::DipBlack,
            dominant_reveal: TypeRevealKind::Whole,
            device: "alternating bright/dark tonal acts, WS-to-ECU scale shifts, dip-black and flash",
            tags: &[
                "contrast",
                "teaser",
                "dip-black",
                "flash",
                "scale-shift",
                "swelling",
            ],
            dna: g8_dna,
        },
    ]
}

/// Look up an editorial grammar by exact ID or normalized slug/name.
pub(crate) fn grammar_by_id(raw: &str) -> Option<EditorialGrammar> {
    let key = raw.trim().to_ascii_lowercase().replace(['_', ' '], "-");
    editorial_grammars()
        .into_iter()
        .find(|g| g.id == key || g.name.to_ascii_lowercase().replace(' ', "-") == key)
}

/// Derive a varied, grammar-appropriate closing beat (brand wordmark solo, minimal URL/tag,
/// brief-derived headline, silent visual hold, or varied concise action line; never repeating
/// "Try it today" across consecutive trailers).
pub(crate) fn derive_closing_copy(
    grammar: Option<&EditorialGrammar>,
    title: Option<&str>,
    ask: &str,
    seed: u64,
) -> Option<String> {
    let clean_title = title
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("Kino");
    let slug: String = clean_title
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .map(|c| c.to_ascii_lowercase())
        .collect();
    let slug = if slug.is_empty() {
        "launch".to_string()
    } else {
        slug
    };

    // Extract a crisp domain/action keyword from the brief ask when available.
    let lower_ask = ask.to_ascii_lowercase();
    let brief_verb = if lower_ask.contains("deploy")
        || lower_ask.contains("release")
        || lower_ask.contains("ci")
    {
        "Deploy on cue"
    } else if lower_ask.contains("postgres")
        || lower_ask.contains("database")
        || lower_ask.contains("storage")
    {
        "Query at zero lag"
    } else if lower_ask.contains("design")
        || lower_ask.contains("canvas")
        || lower_ask.contains("component")
    {
        "Review in sync"
    } else if lower_ask.contains("docs") || lower_ask.contains("search") {
        "Find it instantly"
    } else if lower_ask.contains("contract") || lower_ask.contains("legal") {
        "Close cleanly"
    } else if lower_ask.contains("incident") || lower_ask.contains("on-call") {
        "Stay calm on call"
    } else if lower_ask.contains("cache")
        || lower_ask.contains("monorepo")
        || lower_ask.contains("build")
    {
        "Build in seconds"
    } else if lower_ask.contains("edge")
        || lower_ask.contains("telemetry")
        || lower_ask.contains("routing")
    {
        "Route at the edge"
    } else {
        let fallbacks = ["Ship clean", "Live now", "Built to move", "Ready on cue"];
        fallbacks[(seed as usize) % fallbacks.len()]
    };

    match grammar.map(|g| g.id) {
        Some("daylight-editorial") => {
            // Minimal editorial domain colophon.
            let tlds = ["dev", "io", "co"];
            let tld = tlds[(seed as usize) % tlds.len()];
            Some(format!("{slug}.{tld}"))
        }
        Some("nocturnal-architecture") => {
            // Monumental solo brand wordmark lockup.
            Some(clean_title.to_string())
        }
        Some("swiss-kinetic-print") => {
            // Brief-derived sharp 2-3 word poster headline.
            Some(brief_verb.to_string())
        }
        Some("cold-open-doc") => {
            // Documentary silent visual hold (no closing text card).
            None
        }
        Some("ui-as-cinema") => {
            // Minimal product URL mark.
            Some(format!("{slug}.app"))
        }
        Some("sound-led-montage") => {
            // Punchy 2-word action snap varied by seed.
            let snaps = ["Go live", "Ship now", "Run faster", "Move first"];
            Some(snaps[(seed as usize) % snaps.len()].to_string())
        }
        Some("tactile-cutout") => {
            // Tactile editorial colophon stamp.
            let stamps = [
                format!("Meet {clean_title}"),
                format!("{clean_title} 1.0"),
                "Now open".to_string(),
            ];
            Some(stamps[(seed as usize) % stamps.len()].clone())
        }
        Some("contrast-cut-teaser") => {
            // Stark high-contrast closing hook.
            let hooks = [
                format!("See {clean_title}"),
                brief_verb.to_string(),
                "Live now".to_string(),
            ];
            Some(hooks[(seed as usize) % hooks.len()].clone())
        }
        _ => {
            // Non-grammar reference DNA fallback: rotate cleanly across varied concise lines.
            let pool = [
                format!("{slug}.dev"),
                clean_title.to_string(),
                brief_verb.to_string(),
                "Live now".to_string(),
            ];
            Some(pool[(seed as usize) % pool.len()].clone())
        }
    }
}

/// Compact multi-axis summary extracted from the last 15 to 20 `HouseMemoryRecord`s.
#[derive(Debug, Clone, Default)]
pub(crate) struct HouseRepulsionProfile {
    pub record_count: usize,
    pub recent_fonts: HashSet<String>,
    pub recent_tags: HashSet<String>,
    pub recent_style_vecs: Vec<DnaStyleVector>,
    pub grammar_counts: HashMap<String, usize>,
    pub opening_counts: HashMap<String, usize>,
    pub ending_counts: HashMap<String, usize>,
    pub polarity_counts: HashMap<GradePolarity, usize>,
    pub recent_grammar_order: Vec<String>,
    pub recent_polarities: Vec<GradePolarity>,
}

fn parse_polarity_str(raw: &str) -> Option<GradePolarity> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "dark" | "nocturnal-agx" | "velvet-amber" | "night" | "noir" => Some(GradePolarity::Dark),
        "light" | "linen-paper" | "swiss-cream-cobalt" | "paper" | "daylight" | "linen" => {
            Some(GradePolarity::Light)
        }
        "chromatic" | "chromatic-sage" | "sand-terracotta" | "cobalt" | "sage" | "terracotta" => {
            Some(GradePolarity::Chromatic)
        }
        "neutral" | "natural-film" | "chiaroscuro-split" => Some(GradePolarity::Neutral),
        _ => None,
    }
}

impl HouseRepulsionProfile {
    /// Extract multi-axis novelty repulsion facts from the newest `window` `HouseMemoryRecord`s,
    /// preferring the typed 6-axis `HouseFingerprint` (`rec.fingerprint()`) and falling back to
    /// legacy JSON fields on older records.
    pub(crate) fn from_house(house: &[HouseMemoryRecord], window: usize) -> Self {
        let mut sorted: Vec<&HouseMemoryRecord> = house.iter().collect();
        sorted.sort_by(|a, b| {
            b.saved_at
                .cmp(&a.saved_at)
                .then(b.project_id.cmp(&a.project_id))
        });
        let mut profile = Self::default();
        for rec in sorted.into_iter().take(window.max(1)) {
            profile.record_count += 1;
            let fp = rec.fingerprint();
            let val = serde_json::to_value(rec).unwrap_or(Value::Null);
            let push_font = |fonts: &mut HashSet<String>, s: &str| {
                let lower = s.trim().to_ascii_lowercase();
                if !lower.is_empty() && lower != "unknown" {
                    fonts.insert(lower);
                }
            };
            // Typed 6-axis HouseFingerprint fields first.
            for f in &fp.display_fonts {
                push_font(&mut profile.recent_fonts, f);
            }
            for f in &fp.body_fonts {
                push_font(&mut profile.recent_fonts, f);
            }
            if let Some(ref rev) = fp.dominant_reveal {
                let lower = rev.trim().to_ascii_lowercase();
                if !lower.is_empty() {
                    profile.recent_tags.insert(lower);
                }
            }
            // Legacy font fallbacks for older records.
            for ptr in [
                "/type/family",
                "/type/display",
                "/type/body",
                "/displayFamily",
                "/bodyFamily",
                "/displayFont",
                "/bodyFont",
            ] {
                if let Some(s) = val.pointer(ptr).and_then(Value::as_str) {
                    push_font(&mut profile.recent_fonts, s);
                }
            }
            for arr_key in ["fonts", "displayFonts", "bodyFonts"] {
                if let Some(arr) = val.get(arr_key).and_then(Value::as_array) {
                    for item in arr {
                        if let Some(s) = item.as_str() {
                            push_font(&mut profile.recent_fonts, s);
                        } else if let Some(s) = item.get("family").and_then(Value::as_str) {
                            push_font(&mut profile.recent_fonts, s);
                        }
                    }
                }
            }
            for ptr in ["/deckCards", "/tags"] {
                if let Some(arr) = val.pointer(ptr).and_then(Value::as_array) {
                    for tag in arr.iter().filter_map(Value::as_str) {
                        let lower = tag.trim().to_ascii_lowercase();
                        if !lower.is_empty() {
                            profile.recent_tags.insert(lower);
                        }
                    }
                }
            }
            if let Some(sv) = fp.dna_style_vec {
                profile.recent_style_vecs.push(sv);
            } else {
                for ptr in [
                    "/dnaStyleVec",
                    "/styleVec",
                    "/dnaStyleVector",
                    "/structure/dnaStyleVec",
                    "/structure/styleVec",
                    "/structure/dnaStyleVector",
                ] {
                    if let Some(v) = val.pointer(ptr)
                        && let Ok(sv) = serde_json::from_value::<DnaStyleVector>(v.clone())
                    {
                        profile.recent_style_vecs.push(sv);
                        break;
                    }
                }
            }
            if let Some(pol) = fp.world_polarity.as_deref().and_then(parse_polarity_str) {
                *profile.polarity_counts.entry(pol).or_insert(0) += 1;
                profile.recent_polarities.push(pol);
            } else {
                for ptr in [
                    "/worldPolarity",
                    "/polarity",
                    "/structure/worldPolarity",
                    "/palette",
                ] {
                    if let Some(s) = val.pointer(ptr).and_then(Value::as_str)
                        && let Some(pol) = parse_polarity_str(s)
                    {
                        *profile.polarity_counts.entry(pol).or_insert(0) += 1;
                        profile.recent_polarities.push(pol);
                        break;
                    }
                }
            }
            // Prefer explicit grammarId when present, else typed HouseFingerprint.narrative_form.
            let mut recorded_grammar = false;
            for ptr in ["/grammarId", "/structure/grammarId"] {
                if let Some(s) = val.pointer(ptr).and_then(Value::as_str) {
                    let lower = s.trim().to_ascii_lowercase();
                    if !lower.is_empty() {
                        *profile.grammar_counts.entry(lower.clone()).or_insert(0) += 1;
                        profile.recent_grammar_order.push(lower);
                        recorded_grammar = true;
                        break;
                    }
                }
            }
            if !recorded_grammar {
                if let Some(form) = fp
                    .narrative_form
                    .as_deref()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                {
                    let lower = form.to_ascii_lowercase();
                    *profile.grammar_counts.entry(lower.clone()).or_insert(0) += 1;
                    profile.recent_grammar_order.push(lower);
                } else {
                    for ptr in ["/narrativeForm", "/structure/narrativeForm"] {
                        if let Some(s) = val.pointer(ptr).and_then(Value::as_str) {
                            let lower = s.trim().to_ascii_lowercase();
                            if !lower.is_empty() {
                                *profile.grammar_counts.entry(lower.clone()).or_insert(0) += 1;
                                profile.recent_grammar_order.push(lower);
                                break;
                            }
                        }
                    }
                }
            }
            if let Some(open) = fp
                .opening_device
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                *profile
                    .opening_counts
                    .entry(open.to_ascii_lowercase())
                    .or_insert(0) += 1;
            } else {
                for ptr in ["/openingDevice", "/structure/openingDevice"] {
                    if let Some(s) = val.pointer(ptr).and_then(Value::as_str) {
                        let lower = s.trim().to_ascii_lowercase();
                        if !lower.is_empty() {
                            *profile.opening_counts.entry(lower).or_insert(0) += 1;
                            break;
                        }
                    }
                }
            }
            if let Some(end) = fp
                .ending_device
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
            {
                *profile
                    .ending_counts
                    .entry(end.to_ascii_lowercase())
                    .or_insert(0) += 1;
            } else {
                for ptr in ["/endingDevice", "/structure/endingDevice"] {
                    if let Some(s) = val.pointer(ptr).and_then(Value::as_str) {
                        let lower = s.trim().to_ascii_lowercase();
                        if !lower.is_empty() {
                            *profile.ending_counts.entry(lower).or_insert(0) += 1;
                            break;
                        }
                    }
                }
            }
        }
        profile
    }
}

fn stable_hash(input: &str) -> u64 {
    let mut h: u64 = 14695981039346656037;
    for b in input.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(1099511628211);
    }
    h
}

fn grammar_rejected(
    grammar: &EditorialGrammar,
    rejected_fonts: &HashSet<String>,
    rejected_moves: &HashSet<String>,
    rejected_tags: &HashSet<String>,
) -> bool {
    let disp = grammar.display_font.to_ascii_lowercase();
    let cap = grammar.caption_font.to_ascii_lowercase();
    let mv = grammar.move_name.to_ascii_lowercase();
    let pal = grammar.palette.to_ascii_lowercase();
    let name = grammar.name.to_ascii_lowercase();
    let id = grammar.id.to_ascii_lowercase();
    if rejected_fonts.contains(&disp) || rejected_fonts.contains(&cap) {
        return true;
    }
    if rejected_moves.contains(&mv) {
        return true;
    }
    if rejected_tags.contains(&pal)
        || rejected_tags.contains(&mv)
        || rejected_tags.contains(&name)
        || rejected_tags.contains(&id)
        || rejected_tags.contains(&disp)
        || rejected_tags.contains(&cap)
    {
        return true;
    }
    grammar
        .tags
        .iter()
        .any(|t| rejected_tags.contains(&t.to_ascii_lowercase()))
}

fn min_distance_to_vectors(v: &DnaStyleVector, pool: &[DnaStyleVector]) -> f32 {
    if pool.is_empty() {
        return 1.0;
    }
    pool.iter()
        .map(|other| v.distance(other))
        .fold(f32::INFINITY, f32::min)
}

/// Apply a subtle, grammar-preserving cadence phase shift when a grammar is revisited in a long
/// sequence so repeat visits do not clone identical rhythm curves.
fn diversify_repeat_arc(
    mut grammar: EditorialGrammar,
    repeat_count: usize,
    seed: u64,
) -> EditorialGrammar {
    if repeat_count == 0 || grammar.dna.arc.len() < 3 {
        return grammar;
    }
    // Rotate act order or shift internal boundary fraction cleanly so the rhythm curve diverges
    // while preserving the grammar's overall palette, transitions, and voice.
    let n = grammar.dna.arc.len();
    let shift = ((repeat_count + (seed as usize)) % (n - 1)) + 1;
    let mut rotated = Vec::with_capacity(n);
    for i in 0..n {
        rotated.push(grammar.dna.arc[(i + shift) % n].clone());
    }
    let step = 1.0 / (n as f32);
    for (idx, act_item) in rotated.iter_mut().enumerate() {
        let s = if idx == 0 { 0.0 } else { (idx as f32) * step };
        let e = if idx + 1 == n {
            1.0
        } else {
            ((idx + 1) as f32) * step
        };
        act_item.start_frac = s;
        act_item.end_frac = e;
    }
    grammar.dna.arc = rotated;
    grammar.dna.style_vec = DnaStyleVector::from_direction_dna(&grammar.dna);
    grammar
}

/// Sample one cinema-grade [`EditorialGrammar`] using farthest-point novelty repulsion across
/// the last 18 `HouseMemory` projects (`DnaStyleVector::distance` + font/polarity/opening/ending
/// repeat-count avoidance).
#[allow(clippy::too_many_arguments)]
pub(crate) fn select_editorial_grammar(
    project_id: &str,
    ask: &str,
    house: &[HouseMemoryRecord],
    recent_decks: &[RecentDeckEntry],
    rejected_fonts: &HashSet<String>,
    rejected_moves: &HashSet<String>,
    rejected_tags: &HashSet<String>,
    preferred_polarity: Option<GradePolarity>,
) -> EditorialGrammar {
    let mut profile = HouseRepulsionProfile::from_house(house, RECENT_HOUSE_RECALL_WINDOW);
    for deck in recent_decks.iter().take(RECENT_HOUSE_RECALL_WINDOW) {
        if deck.project_id == project_id {
            continue;
        }
        for card in &deck.cards {
            let lower = card.trim().to_ascii_lowercase();
            if !lower.is_empty() {
                profile.recent_tags.insert(lower);
            }
        }
    }

    let all = editorial_grammars();
    let eligible: Vec<EditorialGrammar> = all
        .iter()
        .filter(|g| !grammar_rejected(g, rejected_fonts, rejected_moves, rejected_tags))
        .cloned()
        .collect();
    let pool = if eligible.is_empty() { all } else { eligible };

    let seed = stable_hash(&format!("{project_id}:{ask}"));
    let total_pol = profile.recent_polarities.len();
    let dark_count = *profile
        .polarity_counts
        .get(&GradePolarity::Dark)
        .unwrap_or(&0);
    let dark_saturated = total_pol >= 2 && (dark_count as f32 / total_pol as f32) >= 0.34;
    let last_pol = profile.recent_polarities.first().copied();
    let last_grammar = profile.recent_grammar_order.first().cloned();

    let best = pool
        .into_iter()
        .enumerate()
        .max_by(|(ia, a), (ib, b)| {
            let score = |idx: usize, g: &EditorialGrammar| -> f64 {
                let g_count = *profile.grammar_counts.get(g.id).unwrap_or(&0)
                    + *profile.grammar_counts.get(g.narrative_form).unwrap_or(&0);
                let open_count = *profile.opening_counts.get(g.opening_device).unwrap_or(&0);
                let end_count = *profile.ending_counts.get(g.ending_device).unwrap_or(&0);
                let max_rep = g_count.max(open_count).max(end_count) as f64;

                let min_dist = f64::from(min_distance_to_vectors(
                    &g.dna.style_vec,
                    &profile.recent_style_vecs,
                ));
                let recent3_dist = f64::from(min_distance_to_vectors(
                    &g.dna.style_vec,
                    &profile.recent_style_vecs[..profile.recent_style_vecs.len().min(3)],
                ));

                let mut s = 10.0 - max_rep * 4.5 + min_dist * 3.0 + recent3_dist * 2.2;

                if last_grammar.as_deref() == Some(g.id)
                    || last_grammar.as_deref() == Some(g.narrative_form)
                {
                    s -= 3.0;
                }
                if last_pol == Some(g.polarity) {
                    s -= 1.25;
                }
                if dark_saturated && g.polarity == GradePolarity::Dark {
                    s -= 3.5;
                }
                if let Some(pref) = preferred_polarity {
                    if g.polarity == pref {
                        s += 1.6;
                    }
                } else if g.polarity != GradePolarity::Dark && total_pol == 0 {
                    // On an empty house memory, slightly prefer non-dark worlds unless asked.
                    s += 0.35;
                }
                if profile
                    .recent_fonts
                    .contains(&g.display_font.to_ascii_lowercase())
                {
                    s -= 1.1;
                }
                let tag_hits = g
                    .tags
                    .iter()
                    .filter(|t| profile.recent_tags.contains(&t.to_ascii_lowercase()))
                    .count();
                s -= (tag_hits as f64) * 0.25;

                // Small deterministic tie-breaker per project/ask.
                let tie = ((seed.wrapping_add((idx as u64).wrapping_mul(2654435761)) >> 16)
                    & 0xFFFF) as f64
                    / 65536.0;
                s + tie * 0.18
            };
            score(*ia, a).total_cmp(&score(*ib, b))
        })
        .map(|(_, g)| g)
        .unwrap_or_else(|| editorial_grammars().remove(0));

    let rep = *profile.grammar_counts.get(best.id).unwrap_or(&0)
        + *profile
            .grammar_counts
            .get(best.narrative_form)
            .unwrap_or(&0);
    diversify_repeat_arc(best, rep, seed)
}

/// Select `count` (2 or 3) maximally distant cinema-grade [`EditorialGrammar`]s via greedy
/// farthest-point selection in `DnaStyleVector` space, guaranteeing:
/// - distinct narrative forms / grammars,
/// - at least 2 distinct `GradePolarity` values (never 3 dark cards; at most 1 dark),
/// - distinct dominant transitions and distinct `TypeRevealKind`s where eligible,
/// - repulsion from recent `HouseMemory` (last 18 projects) and strict exclusion of rejections.
pub(crate) fn select_contrasting_grammars(
    ctx: &AutoSketchContext<'_>,
    house: &[HouseMemoryRecord],
    count: usize,
) -> Vec<EditorialGrammar> {
    let target = if count == 0 {
        SHOWN_COUNT
    } else {
        count.clamp(2, SHOWN_COUNT)
    };
    let mut profile = HouseRepulsionProfile::from_house(house, RECENT_HOUSE_RECALL_WINDOW);
    profile
        .recent_fonts
        .extend(ctx.recent_fonts.iter().cloned());
    profile.recent_tags.extend(ctx.recent_tags.iter().cloned());

    let eligible: Vec<EditorialGrammar> = editorial_grammars()
        .into_iter()
        .filter(|g| !grammar_rejected(g, ctx.rejected_fonts, ctx.rejected_moves, ctx.rejected_tags))
        .collect();
    if eligible.is_empty() {
        return Vec::new();
    }

    let seed = stable_hash(&format!("{}:{}", ctx.project_id, ctx.ask));
    let mut chosen: Vec<EditorialGrammar> = Vec::with_capacity(target);

    for slot in 0..target {
        let mut best_idx: Option<usize> = None;
        let mut best_score = f64::NEG_INFINITY;

        for (idx, cand) in eligible.iter().enumerate() {
            if chosen.iter().any(|c| c.id == cand.id) {
                continue;
            }
            let house_dist = f64::from(min_distance_to_vectors(
                &cand.dna.style_vec,
                &profile.recent_style_vecs,
            ));
            let peer_dist = if chosen.is_empty() {
                1.0
            } else {
                chosen
                    .iter()
                    .map(|c| f64::from(cand.dna.style_vec.distance(&c.dna.style_vec)))
                    .fold(f64::INFINITY, f64::min)
            };

            let mut score = peer_dist * 4.5 + house_dist * 2.5;

            // Enforce polarity diversity: never 3 dark cards (max 1 dark), and guarantee >= 2
            // distinct polarities across the round.
            let dark_so_far = chosen
                .iter()
                .filter(|c| c.polarity == GradePolarity::Dark)
                .count();
            if cand.polarity == GradePolarity::Dark && dark_so_far >= 1 {
                score -= 10.0;
            }
            if !chosen.is_empty() && chosen.iter().all(|c| c.polarity == cand.polarity) {
                score -= 6.0;
            }
            if chosen.iter().any(|c| c.polarity == cand.polarity) {
                score -= 1.8;
            }
            // Prefer at least one bright/chromatic world in slot 0 or 1.
            if slot == 0
                && matches!(
                    cand.polarity,
                    GradePolarity::Light | GradePolarity::Chromatic
                )
            {
                score += 0.6;
            }

            // Maximize contrast on transitions, text reveals, fonts, and palettes.
            if chosen
                .iter()
                .any(|c| c.dominant_transition == cand.dominant_transition)
            {
                score -= 3.2;
            }
            if chosen
                .iter()
                .any(|c| c.dominant_reveal == cand.dominant_reveal)
            {
                score -= 2.8;
            }
            if chosen.iter().any(|c| c.display_font == cand.display_font) {
                score -= 4.0;
            }
            if chosen.iter().any(|c| c.palette == cand.palette) {
                score -= 3.0;
            }

            // HouseMemory repulsion on fonts, tags, and repeat counts.
            let rep = *profile.grammar_counts.get(cand.id).unwrap_or(&0)
                + *profile
                    .grammar_counts
                    .get(cand.narrative_form)
                    .unwrap_or(&0);
            score -= (rep as f64) * 2.4;
            if profile
                .recent_fonts
                .contains(&cand.display_font.to_ascii_lowercase())
            {
                score -= 2.2;
            }
            if profile
                .recent_tags
                .contains(&cand.palette.to_ascii_lowercase())
            {
                score -= 1.8;
            }
            let tag_overlap = cand
                .tags
                .iter()
                .filter(|t| profile.recent_tags.contains(&t.to_ascii_lowercase()))
                .count();
            score -= (tag_overlap as f64) * 0.55;

            let tie = ((seed.wrapping_add((idx as u64).wrapping_mul(2654435761)) >> 16) & 0xFFFF)
                as f64
                / 65536.0;
            score += tie * 0.25;

            if score > best_score {
                best_score = score;
                best_idx = Some(idx);
            }
        }

        if let Some(idx) = best_idx {
            chosen.push(eligible[idx].clone());
        } else {
            break;
        }
    }

    chosen
}

/// Auto-generate 2 to 3 distinct, non-repetitive A/B/C sketch options backed by the 8 cinema-grade
/// editorial grammars, strictly excluding explicit `TasteLog` rejections and rotating away from
/// `HouseMemory`.
pub(crate) fn auto_sketch_candidates(ctx: &AutoSketchContext<'_>) -> Vec<Value> {
    let target = if ctx.count == 0 {
        SHOWN_COUNT
    } else {
        ctx.count.clamp(2, SHOWN_COUNT)
    };
    let chosen = select_contrasting_grammars(ctx, &[], target);

    let source_hint = ctx
        .media_names
        .first()
        .map(String::as_str)
        .unwrap_or("project media");
    let rhythm_note = if ctx.rhythm_marks.is_empty() {
        String::new()
    } else {
        format!(", paced to {} rhythm marks", ctx.rhythm_marks.len())
    };
    let idea_stem = {
        let trimmed = ctx.ask.split_whitespace().collect::<Vec<_>>().join(" ");
        if trimmed.is_empty() {
            "Visual cut".to_string()
        } else {
            plain_text(&trimmed, 52)
        }
    };
    let dur = if ctx.duration.is_finite() && ctx.duration > 0.0 {
        ctx.duration
    } else {
        15.0
    };

    chosen
        .into_iter()
        .map(|g| {
            let detail = plain_text(
                &format!(
                    "{} / {}, {}, {}{}",
                    g.display_font,
                    g.caption_font,
                    g.polarity.as_str(),
                    g.pacing,
                    rhythm_note
                ),
                160,
            );
            json!({
                "name": g.name,
                "grammar": g.id,
                "polarity": g.polarity.as_str(),
                "narrativeForm": g.narrative_form,
                "openingDevice": g.opening_device,
                "endingDevice": g.ending_device,
                "detail": detail,
                "fonts": {
                    "display": g.display_font,
                    "caption": g.caption_font,
                },
                "palette": g.palette,
                "pacing": g.pacing,
                "move": g.move_name,
                "tags": g.tags,
                "treatment": {
                    "idea": plain_text(&format!("{idea_stem}: {}", g.device), limit("idea")),
                    "who": "the viewer",
                    "tension": "what happens in the opening beat",
                    "turn": format!("{} into the focal moment", g.move_name),
                    "move": g.move_name,
                    "ending": format!("{} around {:.0}s", g.ending_device, dur),
                    "type": format!("{}, {}", g.display_font, g.caption_font),
                    "p": 0.4,
                    "source": plain_text(source_hint, limit("source")),
                },
            })
        })
        .collect()
}

/// One contrasting sound-first direction preset for `notes {action:"try", kind:"sound"}`.
#[derive(Debug, Clone)]
pub(crate) struct SoundAuditionPreset {
    pub id: &'static str,
    pub name: &'static str,
    pub energy_arc: &'static str,
    pub song_moves: &'static [&'static str],
    pub sfx_palette: &'static [&'static str],
    pub detail: &'static str,
    pub tags: &'static [&'static str],
    pub sound_dna: SoundDna,
    /// Optional lowpass frequency in Hz for muffle moves during a tension/breath window.
    pub muffle_lowpass_hz: Option<f64>,
    /// Whether this audition features a tape-stop speed/pitch dip before the turn.
    pub tape_stop: bool,
}

/// Six contrasting cinema-grade sound-first direction presets (zero game-pack SFX).
pub(crate) fn sound_audition_presets() -> Vec<SoundAuditionPreset> {
    vec![
        SoundAuditionPreset {
            id: "restrained-foley-pulse",
            name: "Restrained Foley Pulse",
            energy_arc: "warm-underscore -> quiet-mid-breath -> gentle-swell-resolve",
            song_moves: &[
                "l-cut-bed-under-voice",
                "gentle-lowpass-muffle",
                "warm-tail-fade",
            ],
            sfx_palette: &["paper click foley", "soft shutter snap", "subtle room tone"],
            detail: "Tactile foley and warm L-cut underscore with mid-breath lowpass muffle",
            tags: &["foley", "restrained", "l-cut", "muffle", "editorial"],
            sound_dna: SoundDna {
                bpm: 96.0,
                beat_lock_ratio: 0.48,
                beat_phase_ms: 0.0,
                jl_lead_ms: 120.0,
                jl_trail_ms: 420.0,
                dropout_before_drop: 0.0,
                integrated_lufs: -15.0,
                dynamic_range_lu: 9.5,
                accents: vec![
                    accent(0.0, 0.26, -6.5, "paper click foley"),
                    accent(0.0, 0.24, -6.0, "soft shutter snap"),
                ],
            },
            muffle_lowpass_hz: Some(2200.0),
            tape_stop: false,
        },
        SoundAuditionPreset {
            id: "pre-drop-tension-surge",
            name: "Pre-Drop Tension Surge",
            energy_arc: "sparse-pulse -> rising-build -> 450ms-silence-dropout -> drop-montage",
            song_moves: &[
                "pre-drop-silence-dropout",
                "riser-into-downbeat",
                "sub-tail-ringout",
            ],
            sfx_palette: &[
                "optical whip whoosh",
                "deep sub boom impact",
                "cinematic riser swell",
            ],
            detail: "Tight beat lock with 450ms pre-drop silence dropout, analog riser, and deep sub",
            tags: &["dropout", "riser", "sub", "montage", "beat-lock"],
            sound_dna: SoundDna {
                bpm: 130.0,
                beat_lock_ratio: 0.94,
                beat_phase_ms: -20.0,
                jl_lead_ms: 0.0,
                jl_trail_ms: 120.0,
                dropout_before_drop: 0.45,
                integrated_lufs: -11.0,
                dynamic_range_lu: 7.0,
                accents: vec![
                    accent(-0.28, 0.42, -3.5, "cinematic riser swell"),
                    accent(0.0, 0.50, -2.0, "deep sub boom impact"),
                    accent(-0.08, 0.34, -3.0, "optical whip whoosh"),
                ],
            },
            muffle_lowpass_hz: None,
            tape_stop: false,
        },
        SoundAuditionPreset {
            id: "percussive-tape-grid",
            name: "Percussive Tape Grid",
            energy_arc: "immediate-groove -> tape-stop-break -> syncopated-reentry -> crisp-tag",
            song_moves: &[
                "tape-stop-phrase-break",
                "hard-beat-slice",
                "clean-downbeat-tag",
            ],
            sfx_palette: &[
                "tight percussive snap",
                "mechanical key click",
                "dry wooden rim hit",
            ],
            detail: "Dry rhythmic groove broken by a crisp tape-stop turn and tactile percussive snaps",
            tags: &["tape-stop", "percussive", "grid", "click", "dry"],
            sound_dna: SoundDna {
                bpm: 124.0,
                beat_lock_ratio: 0.90,
                beat_phase_ms: 0.0,
                jl_lead_ms: 0.0,
                jl_trail_ms: 60.0,
                dropout_before_drop: 0.25,
                integrated_lufs: -12.0,
                dynamic_range_lu: 6.5,
                accents: vec![
                    accent(0.0, 0.20, -3.5, "tight percussive snap"),
                    accent(0.0, 0.18, -4.5, "mechanical key click"),
                ],
            },
            muffle_lowpass_hz: None,
            tape_stop: true,
        },
        SoundAuditionPreset {
            id: "voice-first-doc-bed",
            name: "Voice-First Doc Bed",
            energy_arc: "cold-open-room -> j-cut-voice-lead -> ducked-bed -> ambient-fade",
            song_moves: &[
                "cold-open-no-music-lead",
                "j-cut-voice-bridge",
                "midrange-vocal-ducking",
            ],
            sfx_palette: &["natural room tone", "quiet desk foley", "soft cloth brush"],
            detail: "Natural room tone cold open with J-cut speech lead and vocal-ducked underscore",
            tags: &["voice-first", "j-cut", "documentary", "natural", "ducking"],
            sound_dna: SoundDna {
                bpm: 90.0,
                beat_lock_ratio: 0.35,
                beat_phase_ms: 0.0,
                jl_lead_ms: 480.0,
                jl_trail_ms: 180.0,
                dropout_before_drop: 0.0,
                integrated_lufs: -16.0,
                dynamic_range_lu: 11.0,
                accents: vec![
                    accent(0.0, 0.32, -8.5, "quiet desk foley"),
                    accent(0.0, 0.35, -9.0, "soft cloth brush"),
                ],
            },
            muffle_lowpass_hz: None,
            tape_stop: false,
        },
        SoundAuditionPreset {
            id: "darkroom-sub-muffle",
            name: "Darkroom Sub Muffle",
            energy_arc: "deep-drone -> lowpass-muffle-corridor -> sub-turn -> cavernous-tail",
            song_moves: &[
                "muffle-lowpass-tunnel",
                "sub-bass-impact-turn",
                "reverb-tail-ringout",
            ],
            sfx_palette: &[
                "deep sub impact",
                "dark air whoosh",
                "low architectural boom",
            ],
            detail: "Lowpass-muffled corridor opening into a resonant sub-bass turn and dark air whoosh",
            tags: &["darkroom", "muffle", "sub", "drone", "architectural"],
            sound_dna: SoundDna {
                bpm: 108.0,
                beat_lock_ratio: 0.72,
                beat_phase_ms: -15.0,
                jl_lead_ms: 140.0,
                jl_trail_ms: 300.0,
                dropout_before_drop: 0.32,
                integrated_lufs: -12.5,
                dynamic_range_lu: 8.5,
                accents: vec![
                    accent(0.0, 0.55, -2.5, "deep sub impact"),
                    accent(-0.12, 0.40, -4.0, "dark air whoosh"),
                ],
            },
            muffle_lowpass_hz: Some(1100.0),
            tape_stop: false,
        },
        SoundAuditionPreset {
            id: "analog-tape-texture",
            name: "Analog Tape Texture",
            energy_arc: "warm-hook -> tape-stop-reset -> kinetic-reentry -> warm-analog-out",
            song_moves: &[
                "tape-stop-turn",
                "muffle-filter-bridge",
                "analog-swell-reentry",
            ],
            sfx_palette: &[
                "analog shutter click",
                "warm air sweep",
                "tactile paper snap",
            ],
            detail: "Warm analog texture with a tape-stop reset, filtered bridge, and tactile foley",
            tags: &["analog", "tape-stop", "warm", "tactile", "sweep"],
            sound_dna: SoundDna {
                bpm: 114.0,
                beat_lock_ratio: 0.78,
                beat_phase_ms: 0.0,
                jl_lead_ms: 160.0,
                jl_trail_ms: 240.0,
                dropout_before_drop: 0.28,
                integrated_lufs: -13.0,
                dynamic_range_lu: 8.0,
                accents: vec![
                    accent(0.0, 0.24, -5.0, "analog shutter click"),
                    accent(-0.10, 0.38, -4.5, "warm air sweep"),
                ],
            },
            muffle_lowpass_hz: Some(1800.0),
            tape_stop: true,
        },
    ]
}

/// Select 3 maximally contrasting sound-first direction auditions, avoiding rejected tags and
/// guaranteeing distinct energy arcs, song moves (dropout/tape-stop/muffle/J-L-cut), and BPM bands.
pub(crate) fn select_sound_auditions(
    project_id: &str,
    ask: &str,
    rejected_tags: &HashSet<String>,
    count: usize,
) -> Vec<SoundAuditionPreset> {
    let target = count.clamp(2, 3);
    let all = sound_audition_presets();
    let eligible: Vec<SoundAuditionPreset> = all
        .iter()
        .filter(|p| {
            !rejected_tags.contains(p.id)
                && !p
                    .tags
                    .iter()
                    .any(|t| rejected_tags.contains(&t.to_ascii_lowercase()))
        })
        .cloned()
        .collect();
    let pool = if eligible.len() >= target {
        eligible
    } else {
        all
    };
    let seed = stable_hash(&format!("sound:{project_id}:{ask}"));
    let mut chosen: Vec<SoundAuditionPreset> = Vec::with_capacity(target);

    for _ in 0..target {
        let mut best_idx = None;
        let mut best_score = f64::NEG_INFINITY;
        for (idx, cand) in pool.iter().enumerate() {
            if chosen.iter().any(|c| c.id == cand.id) {
                continue;
            }
            let mut score = 0.0_f64;
            if chosen.is_empty() {
                score += 1.0;
            } else {
                let min_bpm_gap = chosen
                    .iter()
                    .map(|c| f64::from((cand.sound_dna.bpm - c.sound_dna.bpm).abs()) / 40.0)
                    .fold(f64::INFINITY, f64::min);
                let min_lock_gap = chosen
                    .iter()
                    .map(|c| {
                        f64::from(
                            (cand.sound_dna.beat_lock_ratio - c.sound_dna.beat_lock_ratio).abs(),
                        )
                    })
                    .fold(f64::INFINITY, f64::min);
                let dropout_contrast = if chosen.iter().all(|c| {
                    (c.sound_dna.dropout_before_drop > 0.05)
                        != (cand.sound_dna.dropout_before_drop > 0.05)
                }) {
                    1.2
                } else {
                    0.0
                };
                let tape_contrast = if chosen.iter().all(|c| c.tape_stop != cand.tape_stop) {
                    1.0
                } else {
                    0.0
                };
                let muffle_contrast = if chosen
                    .iter()
                    .all(|c| c.muffle_lowpass_hz.is_some() != cand.muffle_lowpass_hz.is_some())
                {
                    0.9
                } else {
                    0.0
                };
                score += min_bpm_gap * 2.0
                    + min_lock_gap * 2.2
                    + dropout_contrast
                    + tape_contrast
                    + muffle_contrast;
            }
            let tie = ((seed.wrapping_add((idx as u64).wrapping_mul(2654435761)) >> 16) & 0xFFFF)
                as f64
                / 65536.0;
            score += tie * 0.25;
            if score > best_score {
                best_score = score;
                best_idx = Some(idx);
            }
        }
        if let Some(idx) = best_idx {
            chosen.push(pool[idx].clone());
        } else {
            break;
        }
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;

    fn five() -> Value {
        json!([
            { "idea": "the crew skates at dawn", "who": "the crew", "tension": "will they land it?", "turn": "the gap", "move": "whip-pan between spots", "ending": "walking off", "type": "bold sans", "p": 0.6, "source": "dawn.mp4" },
            { "idea": "a dog waits", "who": "a dog", "tension": "will she come?", "turn": "the door", "move": "slow push in", "ending": "the leash", "type": "small serif", "p": 0.2, "source": "dog.mp4" },
            { "idea": "the city hums", "who": "the city", "tension": "who listens?", "turn": "the lights", "move": "speed ramp", "ending": "night", "type": "mono caps", "p": 0.1, "source": "city.mp4" },
            { "idea": "a dog runs", "who": "dog", "tension": "can she catch it?", "turn": "the ball", "move": "push in", "ending": "the ball", "type": "small serif", "p": 0.15, "source": "run.mp4" },
            { "idea": "the crew falls", "who": "Crew", "tension": "will it hurt?", "turn": "the fall", "move": "freeze frame", "ending": "a laugh", "type": "hand cut", "p": 0.3, "source": "fall.mp4" }
        ])
    }

    #[test]
    fn a_list_of_5_drops_the_most_typical_and_shows_3_that_differ() {
        assert!(treatments_problem(&five(), None, None, &[]).is_none());
        let saved = clean_treatments(&five(), None);
        assert_eq!(saved["dropped"], 0);
        // The 2 dogs share who, type and move: the more typical one gives way to the crew's fall.
        assert_eq!(saved["shown"], json!([2, 3, 4]));
        assert_eq!(read_move("a slow whip pan").as_deref(), Some("whip-pan"));
        let mut bad = five();
        bad[1]["who"] = json!("the crew");
        bad[2]["who"] = json!("a crew");
        bad[3]["p"] = json!(2);
        assert_eq!(
            treatments_problem(&bad, None, None, &[]).unwrap(),
            "treatments[3].p is a number 0 to 1 (it is 2): how typical this story is. treatments: 4 of 5 share who \"the crew\"; give at least 3 different whos (now 2). (2 problems) Resend all 5 with these fixed."
        );
    }

    #[test]
    fn a_pick_needs_the_list_and_a_why_without_their_words() {
        let pick = json!({ "pick": "B" });
        assert_eq!(
            treatments_problem(&pick, None, None, &[]).unwrap(),
            "Save the 5 treatments first, then the pick."
        );
        let saved = clean_treatments(&five(), None);
        assert!(
            treatments_problem(&pick, Some(&saved), None, &[])
                .unwrap()
                .starts_with("why is 1 to 80")
        );
        let theirs = json!({ "pick": "B", "quote": "the second one" });
        assert!(treatments_problem(&theirs, Some(&saved), None, &[]).is_none());
        let picked = clean_treatments(&theirs, Some(&saved));
        assert_eq!(
            picked["picked"],
            json!({ "label": "B", "index": 3, "by": "you", "quote": "the second one" })
        );
        assert_eq!(picked_idea(&picked).unwrap()["text"], "a dog runs");
        assert!(leaves_it_to_you("your call") && !leaves_it_to_you("not your call"));
    }

    #[test]
    fn the_ask_lists_the_shown_three_and_the_dropped_one_only_their_message_names() {
        let saved = clean_treatments(&five(), None);
        let mut brief =
            json!({ "treatments": saved, "fields": { "ask": [{ "text": "the skates" }] } });
        let lines = pick_lines(Some(&brief), None);
        assert_eq!(lines[0], "Pick a direction (or say your own):");
        assert_eq!(
            lines[1],
            "A. the city hums \u{b7} the city: who listens? \u{2192} the lights \u{b7} ends on night \u{b7} type: mono caps"
        );
        assert_eq!(
            lines[4],
            "D. the crew skates at dawn \u{b7} the crew: will they land it? \u{2192} the gap \u{b7} ends on walking off \u{b7} type: bold sans \u{b7} dropped as the most typical; only it has \"skates\" from their message"
        );
        let asks = ask_texts(&brief);
        let d = json!({ "pick": "D", "quote": "the skating one" });
        assert!(treatments_problem(&d, Some(&saved), None, &asks).is_none());
        assert_eq!(clean_treatments(&d, Some(&saved))["picked"]["index"], 0);
        assert!(
            treatments_problem(&d, Some(&saved), None, &[])
                .unwrap()
                .starts_with("pick is A, B, C: the letter")
        );
        // The origin search's word, when the dropped one names it, comes first (and needs no ask);
        // its line opens the pick lines.
        let origin = json!({ "query": "skate crew", "words": [
            { "word": "fall", "count": 3, "of": 9 },
            { "word": "dawn", "count": 5, "of": 9 },
            { "word": "night", "count": 5, "of": 9 }
        ], "top": [{ "title": "Dawn \"patrol\" skate", "views": 1_250_000, "seconds": 187.6 }] });
        let lines = pick_lines(Some(&brief), Some(&origin));
        assert_eq!(
            lines[1],
            "origin: \"dawn\" in 5 of 9 titles about \"skate crew\"; top: Dawn patrol skate 1.3M 188 s"
        );
        assert!(
            lines[5].ends_with(
                "dropped as the most typical; it is what this ask is known for (\"dawn\")"
            )
        );
        assert!(treatments_problem(&d, Some(&saved), Some(&origin), &[]).is_none());
        brief["noPlayback"] = json!({ "reason": "Just start" });
        assert!(pick_lines(Some(&brief), None).is_empty());
    }

    #[test]
    fn auto_sketch_candidates_are_distinct_reject_taste_tags_and_rotate_house() {
        let media = vec!["skate_intro.mp4".to_string()];
        let rhythm = vec![0.5, 1.0, 1.5, 2.0];
        let recent_fonts: HashSet<String> = ["mazius display", "commune nuit debout", "ribes"]
            .into_iter()
            .map(String::from)
            .collect();
        let recent_tags: HashSet<String> = ["linen-paper", "nocturnal-agx", "swiss-cream-cobalt"]
            .into_iter()
            .map(String::from)
            .collect();
        let rejected_fonts: HashSet<String> = ["mattone"].into_iter().map(String::from).collect();
        let rejected_moves: HashSet<String> = ["subject-matte-wipe"]
            .into_iter()
            .map(String::from)
            .collect();
        let rejected_tags: HashSet<String> = ["whip"].into_iter().map(String::from).collect();
        let ctx = AutoSketchContext {
            ask: "Make a crisp 20s product launch cut",
            project_id: "proj-new",
            media_names: &media,
            duration: 20.0,
            rhythm_marks: &rhythm,
            recent_fonts: &recent_fonts,
            recent_tags: &recent_tags,
            rejected_fonts: &rejected_fonts,
            rejected_moves: &rejected_moves,
            rejected_tags: &rejected_tags,
            count: 3,
        };
        let cands = auto_sketch_candidates(&ctx);
        assert_eq!(cands.len(), 3);
        let mut fonts = HashSet::new();
        let mut palettes = HashSet::new();
        let mut moves = HashSet::new();
        let mut polarities = HashSet::new();
        for c in &cands {
            let disp = c["fonts"]["display"].as_str().unwrap();
            let pal = c["palette"].as_str().unwrap();
            let mv = c["move"].as_str().unwrap();
            let pol = c["polarity"].as_str().unwrap();
            assert!(!BANNED_DEFAULT_FONTS.contains(&disp.to_ascii_lowercase().as_str()));
            assert!(!rejected_fonts.contains(&disp.to_ascii_lowercase()));
            assert!(!rejected_moves.contains(&mv.to_ascii_lowercase()));
            assert!(!rejected_tags.contains(&pal.to_ascii_lowercase()));
            assert!(
                !recent_fonts.contains(&disp.to_ascii_lowercase()),
                "should rotate away from recent font {disp}"
            );
            assert!(
                !recent_tags.contains(&pal.to_ascii_lowercase()),
                "should rotate away from recent palette {pal}"
            );
            assert!(fonts.insert(disp));
            assert!(palettes.insert(pal));
            assert!(moves.insert(mv));
            polarities.insert(pol);
            assert!(c["detail"].as_str().unwrap().contains("4 rhythm marks"));
            assert_eq!(c["treatment"]["source"], "skate_intro.mp4");
        }
        assert!(
            polarities.len() >= 2,
            "3 sketches must span at least 2 distinct palette polarities: {polarities:?}"
        );
    }

    #[test]
    fn editorial_grammars_have_eight_distinct_non_default_archetypes() {
        let gs = editorial_grammars();
        assert_eq!(gs.len(), 8);
        let mut ids = HashSet::new();
        let mut forms = HashSet::new();
        let mut openings = HashSet::new();
        let mut endings = HashSet::new();
        let mut fonts = HashSet::new();
        let mut non_dark = 0usize;
        for g in &gs {
            assert!(ids.insert(g.id));
            assert!(forms.insert(g.narrative_form));
            assert!(openings.insert(g.opening_device));
            assert!(endings.insert(g.ending_device));
            assert!(fonts.insert(g.display_font));
            assert!(!BANNED_DEFAULT_FONTS.contains(&g.display_font.to_ascii_lowercase().as_str()));
            assert!(!g.dna.arc.is_empty());
            if g.polarity != GradePolarity::Dark {
                non_dark += 1;
            }
        }
        assert!(
            non_dark >= 6,
            "expected >= 6 non-dark grammars, got {non_dark}"
        );
        // Pairwise style distances must be strictly positive between every pair.
        for i in 0..gs.len() {
            for j in (i + 1)..gs.len() {
                let d = gs[i].dna.style_vec.distance(&gs[j].dna.style_vec);
                assert!(
                    d > 0.15,
                    "grammars {} and {} too close in style space: {d}",
                    gs[i].id,
                    gs[j].id
                );
            }
        }
    }

    #[test]
    fn house_repulsion_reads_typed_house_fingerprint_and_steers_away() {
        let nocturnal = grammar_by_id("nocturnal-architecture").expect("nocturnal grammar");
        let mut house = Vec::new();
        for idx in 0..3 {
            let mut rec = HouseMemoryRecord {
                project_id: format!("proj-{idx}"),
                name: format!("Dark SaaS {idx}"),
                family: String::new(),
                rev: 1,
                sig_version: 2,
                saved_at: format!("2026-12-19T22:0{idx}:00.000Z"),
                moments: Vec::new(),
                struct_version: None,
                structure: None,
                type_version: None,
                type_sig: None,
                extra: std::collections::BTreeMap::new(),
            };
            rec.set_fingerprint(&kino_store::agent_state::HouseFingerprint {
                world_polarity: Some("dark".to_string()),
                primary_bg_hex: Some("#0c0d10".to_string()),
                display_fonts: vec![nocturnal.display_font.to_string()],
                body_fonts: vec![nocturnal.caption_font.to_string()],
                dominant_reveal: Some("clip".to_string()),
                narrative_form: Some(nocturnal.narrative_form.to_string()),
                opening_device: Some(nocturnal.opening_device.to_string()),
                ending_device: Some(nocturnal.ending_device.to_string()),
                dna_style_vec: Some(nocturnal.dna.style_vec),
                ..kino_store::agent_state::HouseFingerprint::default()
            });
            house.push(rec);
        }

        let profile = HouseRepulsionProfile::from_house(&house, RECENT_HOUSE_RECALL_WINDOW);
        assert_eq!(profile.record_count, 3);
        assert_eq!(profile.recent_style_vecs.len(), 3);
        assert_eq!(
            profile.polarity_counts.get(&GradePolarity::Dark).copied(),
            Some(3)
        );
        assert!(
            profile
                .recent_fonts
                .contains(&nocturnal.display_font.to_ascii_lowercase())
        );
        assert_eq!(
            profile
                .opening_counts
                .get(nocturnal.opening_device)
                .copied(),
            Some(3)
        );

        let empty = HashSet::new();
        let next = select_editorial_grammar(
            "proj-next",
            "Launch trailer for our cloud runtime",
            &house,
            &[],
            &empty,
            &empty,
            &empty,
            None,
        );
        assert_ne!(next.id, nocturnal.id);
        assert_ne!(next.polarity, GradePolarity::Dark);
    }

    #[test]
    fn derive_closing_copy_varies_across_grammars_and_never_uses_cliche() {
        let grammars = editorial_grammars();
        let mut distinct: HashSet<Option<String>> = HashSet::new();
        for (i, g) in grammars.iter().enumerate() {
            let line = derive_closing_copy(
                Some(g),
                Some("PulseDB"),
                "Launch trailer for instant serverless Postgres",
                i as u64 + 1,
            );
            if let Some(ref text) = line {
                assert!(
                    !text.eq_ignore_ascii_case("try it today"),
                    "cliche closing copy must never be emitted"
                );
            }
            distinct.insert(line);
        }
        assert!(
            distinct.contains(&None),
            "cold-open-doc should support silent visual hold"
        );
        assert!(
            distinct.len() >= 7,
            "expected varied closing beats across 8 grammars, got {distinct:?}"
        );
    }
}
