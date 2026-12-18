//! The origin search (the original's inspire-vetting.mjs originQuery, originPhrase and originOf,
//! inspire.mjs origin, and service-stops.mjs findOrigin): when the brief's about line is saved or
//! changed, kino searches YouTube titles for that quote (and for the quote with the words beside
//! it in the person's message) and keeps what the subject is known for as `state.origin`
//! ({query, phrase, words, top}). The board ask's ask line (stop_lines.rs) and the treatments read
//! it. Nothing else of the person's message is sent. Offline, without yt-dlp or on an error it
//! keeps {query, skipped}; the brief save and its answer never change.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex};
use std::time::{Duration, Instant};

use regex_lite::Regex;
use serde_json::{Map, Value, json};
use unicode_normalization::UnicodeNormalization;

use crate::AgentService;

/// The key a brief save's answer carries the origin in, saved by the call's bookkeeping write
/// (service.rs) and removed from the answer.
pub(crate) const ORIGIN_KEY: &str = "originFound";

const ORIGIN_QUERY_LENGTH: usize = 40;
const ORIGIN_MIN_TITLES: usize = 6;
const ORIGIN_SHARE: f64 = 0.4;
const ORIGIN_VIEWED: usize = 5;
const ORIGIN_VIEWED_IN: usize = 3;
const ORIGIN_VIEWED_SHARE: f64 = 0.25;
const ORIGIN_TOP: usize = 3;
const ORIGIN_MAX_WORDS: usize = 4;
const ORIGIN_PHRASE_WORDS: usize = 6;
/// How many results one origin search asks for (inspire-ytdlp.mjs MAX_SEARCH_COUNT).
const MAX_SEARCH_COUNT: usize = 20;
/// How long the brief's save waits for the search before it answers (service-help.mjs).
const ORIGIN_WAIT: Duration = Duration::from_secs(20);
/// A skipped search is tried again for the same quote after this long (ORIGIN_RETRY_MS).
const ORIGIN_RETRY: Duration = Duration::from_secs(10 * 60);
/// yt-dlp's own limit per search (runYtDlp's timeoutMs).
const SEARCH_LIMIT: Duration = Duration::from_secs(60);
/// Projects whose last try is remembered (capCache).
const TRIED_KEPT: usize = 256;

const COMMON: &str = concat!(
    "the and for with from this that into your you are was were his her their its our not but all ",
    "can has have had out one two new how why what who when where than then them they she him very ",
    "more most just over under about after before also only like make made video videos edit edits ",
    "amv fmv official full part audio lyrics lyric feat"
);
const UPLOAD: &str =
    "vlog playlist compilation gameplay episode season dub sub hour slowed reverb remix version";
const KIND: &str =
    "trailer clip clips short shorts promo reel reels montage teaser ad ads mmv tribute";
static COMMON_WORDS: LazyLock<HashSet<&'static str>> =
    LazyLock::new(|| COMMON.split(' ').collect());
// ASCII word edges, as the original's non-unicode \b.
static EDIT_WORD: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?i)\b(?:edits?|amv|fmv|montage|trailer|tribute|fan ?made|clips?|scenes?|shorts?|reel|moments|twixtor|transitions?)\b")
        .expect("edit word")
});
static CLAUSE_END: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"[.!?;:,]["'”’)\]]*$"#).expect("clause end"));

fn common(word: &str) -> bool {
    COMMON_WORDS.contains(word)
}
fn upload(word: &str) -> bool {
    UPLOAD.split(' ').any(|known| known == word)
}
fn kind(word: &str) -> bool {
    KIND.split(' ').any(|known| known == word)
}

/// The words of a title, lowercase, without those holding an apostrophe (titleWords).
fn title_words(text: &str) -> Vec<String> {
    let text: String = text.nfkc().collect::<String>().to_lowercase();
    let mut words = Vec::new();
    let mut word = String::new();
    for c in text.chars() {
        if word.is_empty() {
            if c.is_alphabetic() {
                word.push(c);
            }
        } else if c.is_alphanumeric() || c == '\'' || c == '’' {
            word.push(c);
        } else {
            words.push(std::mem::take(&mut word));
            if c.is_alphabetic() {
                word.push(c);
            }
        }
    }
    if !word.is_empty() {
        words.push(word);
    }
    words.retain(|word| !word.contains(['\'', '’']));
    words
}

/// A plural's singular: "towers" is "tower" (stem).
fn stem(word: &str) -> String {
    if word.chars().count() > 3 && word.ends_with('s') && !word.ends_with("ss") {
        word[..word.len() - 1].to_string()
    } else {
        word.to_string()
    }
}

fn length(text: &str) -> usize {
    text.encode_utf16().count()
}

/// The subject words as a search, at most ORIGIN_QUERY_LENGTH characters, cut between words
/// (originQuery).
pub(crate) fn origin_query(text: &str) -> String {
    let words = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if length(&words) <= ORIGIN_QUERY_LENGTH {
        return words;
    }
    let chars: Vec<char> = words.chars().collect();
    let cut: String = chars[..ORIGIN_QUERY_LENGTH.min(chars.len())]
        .iter()
        .collect();
    let next = chars.get(ORIGIN_QUERY_LENGTH).copied();
    let kept = match cut.rfind(' ') {
        Some(at) if next != Some(' ') => cut[..at].to_string(),
        _ => cut,
    };
    kept.trim().to_string()
}

/// The quote with the words beside it in the person's message as a second origin search, or ""
/// (originPhrase).
pub(crate) fn origin_phrase(quote: &str, asks: &[String]) -> String {
    let subject = title_words(quote);
    if subject.is_empty() || subject.len() >= ORIGIN_PHRASE_WORDS {
        return String::new();
    }
    let word_of = |token: &str| {
        let lower = token.nfkc().collect::<String>().to_lowercase();
        let trimmed = lower.trim_matches(|c: char| !c.is_alphanumeric());
        trimmed
            .strip_suffix("'s")
            .or_else(|| trimmed.strip_suffix("’s"))
            .unwrap_or(trimmed)
            .to_string()
    };
    let usable = |word: &str| {
        !word.is_empty()
            && word.chars().all(char::is_alphabetic)
            && length(word) >= 3
            && !common(word)
            && !upload(word)
            && !kind(word)
    };
    for ask in asks {
        let tokens: Vec<(String, bool)> = ask
            .split('\n')
            .flat_map(|line| {
                let parts: Vec<&str> = line.split_whitespace().collect();
                let last = parts.len().saturating_sub(1);
                parts
                    .into_iter()
                    .enumerate()
                    .map(|(k, text)| (word_of(text), k == last || CLAUSE_END.is_match(text)))
                    .collect::<Vec<_>>()
            })
            .collect();
        let at = (0..tokens.len()).find(|&k| {
            subject
                .iter()
                .enumerate()
                .all(|(j, word)| tokens.get(k + j).is_some_and(|token| token.0 == *word))
        });
        let Some(at) = at else {
            continue;
        };
        let room = ORIGIN_PHRASE_WORDS - subject.len();
        let mut after: Vec<String> = Vec::new();
        let mut k = at + subject.len();
        while k < tokens.len() && after.len() < room && !tokens[k - 1].1 && usable(&tokens[k].0) {
            after.push(tokens[k].0.clone());
            if tokens[k].1 {
                break;
            }
            k += 1;
        }
        let mut before: Vec<String> = Vec::new();
        if after.is_empty() {
            let mut k = at;
            while k > 0 && before.len() < room && !tokens[k - 1].1 && usable(&tokens[k - 1].0) {
                before.insert(0, tokens[k - 1].0.clone());
                k -= 1;
            }
        }
        let phrase: Vec<String> = before
            .into_iter()
            .chain(subject.iter().cloned())
            .chain(after)
            .collect();
        return if phrase.len() > subject.len() {
            origin_query(&phrase.join(" "))
        } else {
            String::new()
        };
    }
    String::new()
}

fn text_of<'a>(value: &'a Value, key: &str) -> Option<&'a str> {
    value.get(key).and_then(Value::as_str)
}

/// The about line's quote, else its text (`about.quote ?? about.text`).
fn about_words(about: &Value) -> &str {
    text_of(about, "quote")
        .or_else(|| text_of(about, "text"))
        .unwrap_or("")
}

/// What the results say the subject is known for: {words, top} (originOf).
fn origin_of(results: &[Value], about: &Value, ask: &[String]) -> Value {
    let quote = about_words(about);
    let subject: HashSet<String> = title_words(quote)
        .into_iter()
        .filter(|word| length(word) >= 3 && !common(word))
        .map(|word| stem(&word))
        .collect();
    let mut said = subject.clone();
    for text in
        std::iter::once(text_of(about, "text").unwrap_or("")).chain(ask.iter().map(String::as_str))
    {
        said.extend(title_words(text).iter().map(|word| stem(word)));
    }
    let counts = |word: &str| {
        length(word) >= 3
            && !common(word)
            && !EDIT_WORD.is_match(word)
            && !upload(word)
            && !said.contains(word)
    };
    struct Row<'a> {
        result: &'a Value,
        stems: Vec<String>,
        hits: usize,
    }
    let rows: Vec<Row> = results
        .iter()
        .map(|result| {
            let mut stems: Vec<String> = Vec::new();
            for word in title_words(text_of(result, "title").unwrap_or("")) {
                let word = stem(&word);
                if !stems.contains(&word) {
                    stems.push(word);
                }
            }
            let hits = stems.iter().filter(|word| subject.contains(*word)).count();
            Row {
                result,
                stems,
                hits,
            }
        })
        .collect();
    let need = subject.len().min(2);
    let core: Vec<usize> = if need > 0 {
        (0..rows.len()).filter(|&k| rows[k].hits >= need).collect()
    } else {
        Vec::new()
    };
    let core_words: HashSet<&String> = core
        .iter()
        .flat_map(|&k| rows[k].stems.iter().filter(|word| counts(word)))
        .collect();
    let mut relevant = core.clone();
    relevant.extend((0..rows.len()).filter(|&k| {
        need > 0
            && rows[k].hits >= 1
            && rows[k].hits < need
            && rows[k].stems.iter().any(|word| core_words.contains(word))
    }));
    let views = |k: usize| {
        rows[k]
            .result
            .get("views")
            .and_then(Value::as_f64)
            .unwrap_or(0.0)
    };
    let mut viewed = relevant.clone();
    viewed.sort_by(|a, b| views(*b).total_cmp(&views(*a)));
    let top: Vec<Value> = viewed
        .iter()
        .take(ORIGIN_TOP)
        .map(|&k| {
            let result = rows[k].result;
            json!({
                "id": result.get("id").cloned().unwrap_or(Value::Null),
                "title": text_of(result, "title").unwrap_or(""),
                "views": result.get("views").cloned().unwrap_or(json!(0)),
                "seconds": result.get("duration").cloned().unwrap_or(Value::Null),
            })
        })
        .collect();
    if relevant.len() < ORIGIN_MIN_TITLES {
        return json!({ "words": [], "top": top });
    }
    // Per stem, in first-seen order: the titles it is in and how often each form is written.
    let mut found: Vec<StemSeen> = Vec::new();
    for &k in &relevant {
        let mut seen = HashSet::new();
        for word in title_words(text_of(rows[k].result, "title").unwrap_or("")) {
            if !seen.insert(word.clone()) {
                continue;
            }
            let key = stem(&word);
            if !counts(&key) {
                continue;
            }
            let at = match found.iter().position(|entry| entry.0 == key) {
                Some(at) => at,
                None => {
                    found.push((key, Vec::new(), Vec::new()));
                    found.len() - 1
                }
            };
            let entry = &mut found[at];
            if !entry.1.contains(&k) {
                entry.1.push(k);
            }
            match entry.2.iter_mut().find(|form| form.0 == word) {
                Some(form) => form.1 += 1,
                None => entry.2.push((word, 1)),
            }
        }
    }
    let most_viewed: HashSet<usize> = viewed.iter().take(ORIGIN_VIEWED).copied().collect();
    let of = relevant.len();
    let mut words: Vec<(String, usize, usize)> = found
        .into_iter()
        .map(|(_, titles, mut forms)| {
            forms.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
            let in_viewed = titles.iter().filter(|k| most_viewed.contains(k)).count();
            (forms[0].0.clone(), titles.len(), in_viewed)
        })
        .filter(|(_, count, in_viewed)| {
            let count = *count;
            count >= 3
                && (count as f64 >= ORIGIN_SHARE * of as f64
                    || (count as f64 >= ORIGIN_VIEWED_SHARE * of as f64
                        && *in_viewed >= ORIGIN_VIEWED_IN))
        })
        .collect();
    words.sort_by(|a, b| {
        b.2.cmp(&a.2)
            .then(b.1.cmp(&a.1))
            .then_with(|| a.0.cmp(&b.0))
    });
    let words: Vec<Value> = words
        .into_iter()
        .take(ORIGIN_MAX_WORDS)
        .map(|(word, count, _)| json!({ "word": word, "count": count, "of": of }))
        .collect();
    json!({ "words": words, "top": top })
}

/// The search rows yt-dlp printed, as the original's parseSearchLines keeps them: a video id
/// seen once, not live, with a length.
fn search_rows(printed: &str) -> Vec<Value> {
    let mut seen = HashSet::new();
    printed
        .lines()
        .filter_map(|line| serde_json::from_str::<Value>(line.trim()).ok())
        .filter_map(|entry| {
            let id = entry.get("id").and_then(Value::as_str)?;
            let valid = id.len() == 11
                && id
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
            let live = matches!(
                entry.get("live_status").and_then(Value::as_str),
                Some("is_live" | "is_upcoming" | "post_live")
            );
            let duration = entry
                .get("duration")
                .and_then(Value::as_f64)
                .filter(|d| d.is_finite() && *d > 0.0)?;
            if !valid || live || !seen.insert(id.to_string()) {
                return None;
            }
            let title: String = text_of(&entry, "title")
                .unwrap_or("")
                .chars()
                .take(200)
                .collect();
            let mut row =
                json!({ "id": format!("yt:{id}"), "title": title, "duration": duration.round() });
            if let Some(views) = entry
                .get("view_count")
                .and_then(Value::as_f64)
                .filter(|v| v.is_finite())
            {
                row["views"] = json!(views.round().max(0.0) as u64);
            }
            Some(row)
        })
        .collect()
}

/// What the person's subject is known for (inspire.mjs origin): both searches at once; with a
/// phrase its words come first. Blocking (runs yt-dlp).
fn search_origin(command: Option<PathBuf>, about: &Value, ask: &[String]) -> Value {
    let quote = about_words(about);
    let query = origin_query(quote);
    let phrase = origin_phrase(quote, ask);
    let mut base = Map::new();
    base.insert("query".into(), json!(query));
    if !phrase.is_empty() {
        base.insert("phrase".into(), json!(phrase));
    }
    let Some(command) = command else {
        base.insert("skipped".into(), json!("kino cannot search YouTube here"));
        return Value::Object(base);
    };
    let search = |words: &str| -> Result<Vec<Value>, String> {
        let words: String = words.chars().take(120).collect();
        let printed = crate::ref_fetch::run_ytdlp(
            &command,
            &crate::footage_finder::ytdlp_args(&[
                "--flat-playlist",
                "--dump-json",
                &format!("ytsearch{MAX_SEARCH_COUNT}:{words}"),
            ]),
            SEARCH_LIMIT,
        )?;
        Ok(search_rows(&printed))
    };
    let (named, beside) = std::thread::scope(|scope| {
        let second = (!phrase.is_empty()).then(|| scope.spawn(|| search(&phrase)));
        let first = search(&query);
        (
            first,
            second.map(|handle| {
                handle
                    .join()
                    .unwrap_or_else(|_| Err("the search stopped".into()))
            }),
        )
    });
    let failed = [Some(&named), beside.as_ref()]
        .into_iter()
        .flatten()
        .find_map(|answer| answer.as_ref().err());
    let all_failed = named.is_err() && beside.as_ref().is_none_or(Result::is_err);
    if let (Some(error), true) = (failed, all_failed) {
        let reason = if error == crate::ref_fetch::NO_YTDLP {
            "yt-dlp is not installed".to_string()
        } else {
            let flat = error.split_whitespace().collect::<Vec<_>>().join(" ");
            format!(
                "the search failed: {}",
                flat.chars().take(80).collect::<String>()
            )
        };
        base.insert("skipped".into(), json!(reason));
        return Value::Object(base);
    }
    let named = named.ok().map(|rows| origin_of(&rows, about, ask));
    let beside = beside
        .and_then(Result::ok)
        .map(|rows| origin_of(&rows, about, ask));
    let list = |found: &Option<Value>, key: &str| -> Vec<Value> {
        found
            .as_ref()
            .and_then(|found| found[key].as_array().cloned())
            .unwrap_or_default()
    };
    if phrase.is_empty() {
        base.insert("words".into(), json!(list(&named, "words")));
        base.insert("top".into(), json!(list(&named, "top")));
        return Value::Object(base);
    }
    let first: HashSet<String> = list(&beside, "words")
        .iter()
        .map(|entry| stem(&entry["word"].as_str().unwrap_or("").to_lowercase()))
        .collect();
    let words: Vec<Value> = list(&beside, "words")
        .into_iter()
        .map(|mut entry| {
            entry["query"] = json!(phrase);
            entry
        })
        .chain(list(&named, "words").into_iter().filter(|entry| {
            !first.contains(&stem(&entry["word"].as_str().unwrap_or("").to_lowercase()))
        }))
        .take(ORIGIN_MAX_WORDS)
        .collect();
    let mut ids = HashSet::new();
    let top: Vec<Value> = list(&beside, "top")
        .into_iter()
        .chain(list(&named, "top"))
        .filter(|item| ids.insert(item["id"].to_string()))
        .take(ORIGIN_TOP)
        .collect();
    base.insert("words".into(), json!(words));
    base.insert("top".into(), json!(top));
    Value::Object(base)
}

/// A stem with the titles it is in and how often each written form is used.
type StemSeen = (String, Vec<usize>, Vec<(String, usize)>);

/// One project's last try: (query, phrase, when).
type Try = (String, String, Instant);

/// The last try per project. After a restart the first save tries again.
static TRIED: LazyLock<Mutex<HashMap<String, Try>>> = LazyLock::new(|| Mutex::new(HashMap::new()));

/// The search a saved brief asks for: (query, phrase) of its about line, or None without one.
pub(crate) fn wanted(brief: Option<&Value>) -> Option<(String, String)> {
    let about = &brief?["fields"]["about"];
    let words = about_words(about);
    let query = origin_query(words);
    if query.is_empty() {
        return None;
    }
    let asks = crate::brief_save::asks_of(brief);
    Some((query, origin_phrase(words, &asks)))
}

/// After a brief save (findOrigin): the origin to keep, or None when the kept one stands (same
/// quote and phrase, and not a skipped one due a retry). Waits up to ORIGIN_WAIT; a slower search
/// finishes and stores itself later. `brief` is the saved brief, `kept` the state's origin.
pub(crate) async fn find_origin(
    svc: &AgentService,
    project_id: &str,
    brief: Option<&Value>,
    kept: Option<&Value>,
) -> Option<Value> {
    let (query, phrase) = wanted(brief)?;
    let same = kept.is_some_and(|kept| {
        kept["query"].as_str() == Some(query.as_str())
            && kept["phrase"].as_str().unwrap_or("") == phrase
    });
    // The guard stays in this block: the search below awaits.
    {
        let mut tried = TRIED.lock().ok()?;
        if same {
            let skipped = kept.is_some_and(|kept| !kept["skipped"].is_null());
            let recent = tried.get(project_id).is_some_and(|last| {
                last.0 == query && last.1 == phrase && last.2.elapsed() < ORIGIN_RETRY
            });
            if !skipped || recent {
                return None;
            }
        }
        tried.insert(project_id.to_string(), (query, phrase, Instant::now()));
        if tried.len() > TRIED_KEPT
            && let Some(oldest) = tried
                .iter()
                .min_by_key(|entry| entry.1.2)
                .map(|entry| entry.0.clone())
        {
            tried.remove(&oldest);
        }
    }
    let about = brief?["fields"]["about"].clone();
    let asks = crate::brief_save::asks_of(brief);
    let command = (!crate::inspire::is_offline(svc))
        .then(|| crate::ref_fetch::ytdlp_command(svc.config().ytdlp.as_deref()));
    let mut job = tokio::task::spawn_blocking(move || search_origin(command, &about, &asks));
    match tokio::time::timeout(ORIGIN_WAIT, &mut job).await {
        Ok(found) => found.ok(),
        Err(_) => {
            let svc = svc.clone();
            let project_id = project_id.to_string();
            tokio::spawn(async move {
                if let Ok(found) = job.await {
                    let _ = svc
                        .agent_state()
                        .update(&project_id, |draft| keep(draft, &found))
                        .await;
                }
            });
            None
        }
    }
}

/// Keeps `found` as the state's origin when the about line still asks for that search (a line
/// changed while the search ran is searched at the next save).
pub(crate) fn keep(state: &mut kino_store::AgentState, found: &Value) {
    let asked = (
        found["query"].as_str().unwrap_or(""),
        found["phrase"].as_str().unwrap_or(""),
    );
    if wanted(state.brief.as_ref())
        .is_some_and(|(query, phrase)| (query.as_str(), phrase.as_str()) == asked)
    {
        state.extra.insert("origin".into(), found.clone());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_query_and_phrase_follow_the_quote_and_the_words_beside_it() {
        assert_eq!(origin_query("  the   keeper "), "the keeper");
        assert_eq!(
            origin_query("a very long name for a subject that goes on and on past forty"),
            "a very long name for a subject that goes"
        );
        assert_eq!(
            origin_query("abcdefghij abcdefghij abcdefghij abcdefghij more"),
            "abcdefghij abcdefghij abcdefghij"
        );
        let asks = vec!["Make an edit of the Keeper's tower, at dawn.".to_string()];
        assert_eq!(origin_phrase("the keeper", &asks), "the keeper tower");
        let before = vec!["I love lighthouse keeper".to_string()];
        assert_eq!(origin_phrase("keeper", &before), "love lighthouse keeper");
        assert_eq!(origin_phrase("keeper", &["no match".to_string()]), "");
    }

    #[test]
    fn known_words_are_shared_by_enough_of_the_relevant_titles() {
        let titles = [
            ("Keeper tower climb", 900),
            ("Keepers of the tower", 800),
            ("keeper tower at night", 700),
            ("The keeper: tower edit", 600),
            ("Keeper lantern tower", 500),
            ("keeper storm", 400),
            ("Unrelated cooking video", 300),
        ];
        let results: Vec<Value> = titles
            .iter()
            .enumerate()
            .map(|(k, (title, views))| json!({ "id": format!("yt:{k}"), "title": title, "views": views, "duration": 60 }))
            .collect();
        let about = json!({ "text": "the keeper", "quote": "keeper" });
        let found = origin_of(&results, &about, &[]);
        assert_eq!(
            found["words"],
            json!([{ "word": "tower", "count": 5, "of": 6 }])
        );
        assert_eq!(found["top"].as_array().map(Vec::len), Some(3));
        assert_eq!(found["top"][0]["title"], "Keeper tower climb");
        // Fewer than six titles about the subject: no words, the top stays.
        let few = origin_of(&results[..4], &about, &[]);
        assert_eq!(few["words"], json!([]));
    }
}
