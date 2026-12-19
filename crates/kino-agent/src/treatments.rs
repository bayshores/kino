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

use std::collections::{BTreeSet, HashSet};
use std::sync::LazyLock;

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

struct SketchArchetype {
    name: &'static str,
    palette: &'static str,
    display_font: &'static str,
    caption_font: &'static str,
    move_name: &'static str,
    pacing: &'static str,
    device: &'static str,
    tags: &'static [&'static str],
}

const SKETCH_ARCHETYPES: [SketchArchetype; 8] = [
    SketchArchetype {
        name: "Editorial Paper",
        palette: "paper",
        display_font: "Bodoni Moda",
        caption_font: "Familjen Grotesk",
        move_name: "headline-write",
        pacing: "phrase_flow",
        device: "quiet editorial pull-quote over warm paper",
        tags: &["paper", "editorial", "serif", "phrase_flow"],
    },
    SketchArchetype {
        name: "Kinetic Poster",
        palette: "poster",
        display_font: "Big Shoulders",
        caption_font: "Bricolage Grotesque",
        move_name: "accent-hit",
        pacing: "beat_cut",
        device: "tight beat-cut montage with punchy display type",
        tags: &["poster", "bold", "beat_cut", "accent-hit"],
    },
    SketchArchetype {
        name: "Cobalt Frame",
        palette: "cobalt",
        display_font: "Unbounded",
        caption_font: "Instrument Sans",
        move_name: "push",
        pacing: "phrase_flow",
        device: "focal push into a crisp geometric frame",
        tags: &["cobalt", "modern", "push", "frame"],
    },
    SketchArchetype {
        name: "Daylight Clean",
        palette: "daylight",
        display_font: "Syne",
        caption_font: "Hanken Grotesk",
        move_name: "build-in",
        pacing: "free",
        device: "airy daylight staggered type reveal",
        tags: &["daylight", "clean", "sans", "build-in"],
    },
    SketchArchetype {
        name: "Contrast Impact",
        palette: "contrast",
        display_font: "Anybody",
        caption_font: "Schibsted Grotesk",
        move_name: "whip",
        pacing: "beat_cut",
        device: "high-contrast whip-cut cadence",
        tags: &["contrast", "punchy", "whip", "beat_cut"],
    },
    SketchArchetype {
        name: "Sage Drift",
        palette: "sage",
        display_font: "Young Serif",
        caption_font: "Familjen Grotesk",
        move_name: "drift",
        pacing: "phrase_flow",
        device: "tinted sage slow focal drift",
        tags: &["sage", "calm", "serif", "drift"],
    },
    SketchArchetype {
        name: "Linen Story",
        palette: "linen",
        display_font: "Gloock",
        caption_font: "Schibsted Grotesk",
        move_name: "focus-band",
        pacing: "phrase_flow",
        device: "warm linen narrative focus band",
        tags: &["linen", "warm", "serif", "focus-band"],
    },
    SketchArchetype {
        name: "Data Sharp",
        palette: "data",
        display_font: "Montserrat",
        caption_font: "Bricolage Grotesque",
        move_name: "decode",
        pacing: "beat_cut",
        device: "sharp kinetic type decode on dark slate",
        tags: &["data", "sharp", "decode", "beat_cut"],
    },
];

fn stable_hash(input: &str) -> u64 {
    let mut h: u64 = 14695981039346656037;
    for b in input.bytes() {
        h ^= u64::from(b);
        h = h.wrapping_mul(1099511628211);
    }
    h
}

fn is_rejected(arch: &SketchArchetype, ctx: &AutoSketchContext<'_>) -> bool {
    let disp = arch.display_font.to_ascii_lowercase();
    let cap = arch.caption_font.to_ascii_lowercase();
    let mv = arch.move_name.to_ascii_lowercase();
    let pal = arch.palette.to_ascii_lowercase();
    let name = arch.name.to_ascii_lowercase();
    if ctx.rejected_fonts.contains(&disp) || ctx.rejected_fonts.contains(&cap) {
        return true;
    }
    if ctx.rejected_moves.contains(&mv) {
        return true;
    }
    if ctx.rejected_tags.contains(&pal)
        || ctx.rejected_tags.contains(&mv)
        || ctx.rejected_tags.contains(&name)
        || ctx.rejected_tags.contains(&disp)
        || ctx.rejected_tags.contains(&cap)
    {
        return true;
    }
    arch.tags
        .iter()
        .any(|t| ctx.rejected_tags.contains(&t.to_ascii_lowercase()))
}

fn recall_penalty(arch: &SketchArchetype, ctx: &AutoSketchContext<'_>) -> usize {
    let mut score = 0usize;
    if ctx
        .recent_fonts
        .contains(&arch.display_font.to_ascii_lowercase())
    {
        score += 4;
    }
    if ctx
        .recent_fonts
        .contains(&arch.caption_font.to_ascii_lowercase())
    {
        score += 2;
    }
    if ctx.recent_tags.contains(&arch.palette.to_ascii_lowercase()) {
        score += 3;
    }
    if ctx
        .recent_tags
        .contains(&arch.move_name.to_ascii_lowercase())
    {
        score += 2;
    }
    for tag in arch.tags {
        if ctx.recent_tags.contains(&tag.to_ascii_lowercase()) {
            score += 2;
        }
    }
    score
}

/// Auto-generate 2 to 3 distinct, non-repetitive A/B/C sketch options from the brief, media,
/// borrowed rhythm marks, and `HouseMemory` steering, strictly excluding explicit `TasteLog`
/// rejections (never locking onto past winners).
pub(crate) fn auto_sketch_candidates(ctx: &AutoSketchContext<'_>) -> Vec<Value> {
    let target = if ctx.count == 0 {
        SHOWN_COUNT
    } else {
        ctx.count.clamp(2, SHOWN_COUNT)
    };
    let seed = stable_hash(&format!("{}:{}", ctx.project_id, ctx.ask));
    let mut eligible: Vec<(usize, u64, &SketchArchetype)> = SKETCH_ARCHETYPES
        .iter()
        .enumerate()
        .filter(|(_, arch)| !is_rejected(arch, ctx))
        .map(|(idx, arch)| {
            let penalty = recall_penalty(arch, ctx);
            let tie = seed.wrapping_add((idx as u64).wrapping_mul(2654435761));
            (penalty, tie, arch)
        })
        .collect();
    eligible.sort_by_key(|(penalty, tie, _)| (*penalty, *tie));

    let mut chosen: Vec<&SketchArchetype> = Vec::with_capacity(target);
    let mut used_fonts: HashSet<&str> = HashSet::new();
    let mut used_palettes: HashSet<&str> = HashSet::new();
    let mut used_moves: HashSet<&str> = HashSet::new();
    let mut used_pacing: HashSet<&str> = HashSet::new();

    // Prefer fresh (lowest-penalty) archetypes first so Recall rotation beats repeating a recent
    // font/palette just to fill a third pacing bucket.
    let min_penalty = eligible.first().map(|(p, _, _)| *p).unwrap_or(0);
    let mut tiers: Vec<usize> = vec![min_penalty];
    if eligible.iter().any(|(p, _, _)| *p > min_penalty) {
        tiers.push(usize::MAX);
    }
    for cap in tiers {
        // Pass 1: maximize diversity across font, palette, move, and pacing skeleton.
        for (penalty, _, arch) in &eligible {
            if chosen.len() >= target {
                break;
            }
            if *penalty > cap || chosen.iter().any(|c| c.name == arch.name) {
                continue;
            }
            if !used_fonts.contains(arch.display_font)
                && !used_palettes.contains(arch.palette)
                && !used_moves.contains(arch.move_name)
                && !used_pacing.contains(arch.pacing)
            {
                used_fonts.insert(arch.display_font);
                used_palettes.insert(arch.palette);
                used_moves.insert(arch.move_name);
                used_pacing.insert(arch.pacing);
                chosen.push(arch);
            }
        }
        // Pass 2: allow repeating a pacing skeleton while keeping distinct fonts, palettes, and moves.
        for (penalty, _, arch) in &eligible {
            if chosen.len() >= target {
                break;
            }
            if *penalty > cap || chosen.iter().any(|c| c.name == arch.name) {
                continue;
            }
            if !used_fonts.contains(arch.display_font)
                && !used_palettes.contains(arch.palette)
                && !used_moves.contains(arch.move_name)
            {
                used_fonts.insert(arch.display_font);
                used_palettes.insert(arch.palette);
                used_moves.insert(arch.move_name);
                chosen.push(arch);
            }
        }
        // Pass 3: fill remaining slots from non-rejected distinct archetypes within this tier.
        for (penalty, _, arch) in &eligible {
            if chosen.len() >= target {
                break;
            }
            if *penalty > cap || chosen.iter().any(|c| c.name == arch.name) {
                continue;
            }
            chosen.push(arch);
        }
    }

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
        .map(|arch| {
            let detail = plain_text(
                &format!(
                    "{} ({} / {}, {}, {}){}",
                    arch.device,
                    arch.display_font,
                    arch.caption_font,
                    arch.palette,
                    arch.pacing,
                    rhythm_note
                ),
                160,
            );
            json!({
                "name": arch.name,
                "detail": detail,
                "fonts": {
                    "display": arch.display_font,
                    "caption": arch.caption_font,
                },
                "palette": arch.palette,
                "pacing": arch.pacing,
                "move": arch.move_name,
                "tags": arch.tags,
                "treatment": {
                    "idea": plain_text(&format!("{idea_stem}: {}", arch.device), limit("idea")),
                    "who": "the viewer",
                    "tension": "what happens in the opening beat",
                    "turn": format!("{} into the focal moment", arch.move_name),
                    "move": arch.move_name,
                    "ending": format!("clean hold around {:.0}s", dur),
                    "type": format!("{}, {}", arch.display_font, arch.caption_font),
                    "p": 0.4,
                    "source": plain_text(source_hint, limit("source")),
                },
            })
        })
        .collect()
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
        let recent_fonts: HashSet<String> = ["bodoni moda", "big shoulders", "unbounded"]
            .into_iter()
            .map(String::from)
            .collect();
        let recent_tags: HashSet<String> = ["paper", "poster", "cobalt"]
            .into_iter()
            .map(String::from)
            .collect();
        let rejected_fonts: HashSet<String> = ["anybody"].into_iter().map(String::from).collect();
        let rejected_moves: HashSet<String> = ["drift"].into_iter().map(String::from).collect();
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
        for c in &cands {
            let disp = c["fonts"]["display"].as_str().unwrap();
            let pal = c["palette"].as_str().unwrap();
            let mv = c["move"].as_str().unwrap();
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
            assert!(c["detail"].as_str().unwrap().contains("4 rhythm marks"));
            assert_eq!(c["treatment"]["source"], "skate_intro.mp4");
        }
    }
}
