//! The person's own words: is a quote really something they said?

use super::*;

/// The words of a text, lowercase, apostrophes kept inside a word ("don't").
pub(super) fn words_of(text: &str) -> Vec<String> {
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
pub(super) fn unspaced(text: &str) -> bool {
    text.chars().any(|c| {
        matches!(c as u32,
            0x4E00..=0x9FFF | 0x3400..=0x4DBF | 0x3040..=0x309F | 0x30A0..=0x30FF
            | 0x0E00..=0x0E7F | 0x0E80..=0x0EFF | 0x1780..=0x17FF | 0x1000..=0x109F)
    })
}

pub(super) fn squash(text: &str) -> String {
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

pub(super) fn sentences(text: &str) -> Vec<String> {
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
pub(super) fn closest_sentence(quote: &str, texts: &[String]) -> String {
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
        .filter(|note| {
            note["typed"] == true
                || crate::note::Note::read(note).is_some_and(|note| note.is_from_person())
        })
        .filter_map(|note| note["text"].as_str().map(String::from));
    stops
        .chain(notes)
        .filter(|w| !w.trim().is_empty())
        .collect()
}

/// A stop that went on without a person.
pub(super) fn unseen(round: &Value) -> bool {
    round["status"] == crate::stops::NO_PERSON_STATUS
}

/// What the person is known to have said, for the quote check.
pub(super) struct Said {
    texts: Vec<String>,
    logged: Vec<String>,
    missing: bool,
    pub(super) none: bool,
}

pub(super) fn said_by(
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

pub(super) fn not_said(place: &str, quote: &str, said: &Said) -> Refusal {
    let mut refused = not_said_about(place, quote, said);
    if place == "treatments.quote" {
        refused.message.push_str(" For a pick, by:\"guessed\" is not a field (a pick takes pick, quote and why): send your own pick {pick:\"A\", why:\"<why a viewer would retell it, 1 to 80 characters>\"}. If they said \"your call\", record it first: notes {action:\"answer\", id:\"treatments\", words:\"<their words>\", read_as:\"your call\"}.");
    }
    refused
}

pub(super) fn not_said_about(place: &str, quote: &str, said: &Said) -> Refusal {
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

pub(super) fn quote_problem(place: &str, quote: &str, said: &Said) -> Option<Refusal> {
    (said.missing || !is_said(quote, &said.texts)).then(|| not_said(place, quote, said))
}
