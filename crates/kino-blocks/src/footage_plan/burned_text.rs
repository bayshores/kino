//! Burned-in text of any clip (`engine/footage/burned.js`, the text part): the lines a reader found
//! on a clip's frames sorted into marks (the same words in one place near an edge), subtitles (low
//! and centered lines, one stretch per line said) and the readable lines per frame; then where in
//! the file a shot shows lettering and the least shift that clears it.
//!
//! Plain data in, plain data out, as the original: frames are `[{t, lines: [{box, s}]}]` and the
//! answers the same JSON, key for key (`kino-parity/tests/footage_plan_parity.rs` runs both).

use std::sync::LazyLock;

use regex::Regex;
use serde_json::{Map, Value, json};

use super::{jmax, jmin, js_num, order, whole};

/// `SUBTITLE_LOW`: a line whose middle sits this low or lower is subtitle-low.
pub const SUBTITLE_LOW: f64 = 0.72;
/// `SUBTITLE_CENTER`: ... and whose middle is within this distance across of the middle.
pub const SUBTITLE_CENTER: f64 = 0.15;
/// `MARK_FRAMES`: a mark shows on at least this share of the frames read (2 at least).
pub const MARK_FRAMES: f64 = 0.5;
/// `SAME_PLACE`: two boxes are one place when their middles are this close.
const SAME_PLACE: f64 = 0.04;
/// `MARK_LINE_MOST`: a logo-sized line is at most this wide and high.
pub const MARK_LINE_MOST: [f64; 2] = [0.25, 0.1];
/// `MARK_EDGE`: a mark lies within this distance of one frame edge.
pub const MARK_EDGE: f64 = 0.2;
/// `WORD_LINE_LEAST`: a line under this share of the picture's height is too small to read.
pub const WORD_LINE_LEAST: f64 = 0.012;
/// `WORD_LINES_MOST`: a frame keeps at most this many lines, the tallest first.
pub const WORD_LINES_MOST: usize = 48;
/// `SHIFT_MOST`: a found in-point shift may move this far (seconds).
pub const SHIFT_MOST: f64 = 1.0;

fn rx(pattern: &str) -> Regex {
    Regex::new(pattern).expect("a fixed pattern")
}

static NOT_WORD: LazyLock<Regex> = LazyLock::new(|| rx(r"[^\p{L}\p{N}]+"));
static END_MARKS: LazyLock<Regex> = LazyLock::new(|| rx(r"^[^\p{L}\p{N}]+|[^\p{L}\p{N}]+$"));
static JOINED: LazyLock<Regex> = LazyLock::new(|| rx(r"^[\p{L}\p{N}]+(?:['’-][\p{L}\p{N}]+)*$"));
static NUMBER: LazyLock<Regex> = LazyLock::new(|| rx(r#"^\p{N}+(?:[.,:/'"-]+\p{N}+)*$"#));
static VOWEL: LazyLock<Regex> = LazyLock::new(|| rx(r"(?i)[aeiouàáâãäåæèéêëìíîïòóôõöøùúûü]"));
static DIGITS: LazyLock<Regex> = LazyLock::new(|| rx(r"\p{N}+"));
static LETTER: LazyLock<Regex> = LazyLock::new(|| rx(r"\p{L}"));
static LATIN: LazyLock<Regex> = LazyLock::new(|| rx(r"^\p{Script=Latin}$"));
static DIGIT: LazyLock<Regex> = LazyLock::new(|| rx(r"\p{N}"));
static WORDY: LazyLock<Regex> = LazyLock::new(|| rx(r"[\p{L}\p{N}]"));

/// `String(value ?? "")`: a line's text as the original reads it.
fn text_of(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => js_num(n.as_f64().unwrap_or(f64::NAN)),
        Some(Value::Bool(b)) => b.to_string(),
        Some(Value::Array(_)) | Some(Value::Object(_)) => "[object Object]".into(),
    }
}

/// `text.slice(0, n)`: the first `n` UTF-16 units, as JavaScript counts them.
fn js_slice(text: &str, n: usize) -> String {
    let units: Vec<u16> = text.encode_utf16().take(n).collect();
    String::from_utf16_lossy(&units)
}

fn num(value: Option<&Value>) -> f64 {
    value.and_then(Value::as_f64).unwrap_or(f64::NAN)
}

/// A box list as four numbers (a missing or non-number entry NaN, as destructuring reads it).
fn four(value: &Value) -> [f64; 4] {
    let at = |i: usize| num(value.get(i));
    [at(0), at(1), at(2), at(3)]
}

fn is_box(value: Option<&Value>) -> bool {
    value
        .and_then(Value::as_array)
        .is_some_and(|list| list.len() == 4)
}

fn round3(value: f64) -> f64 {
    whole(value * 1000.0) / 1000.0
}

fn round2(value: f64) -> f64 {
    whole(value * 100.0) / 100.0
}

fn middle_of([x, y, w, h]: [f64; 4]) -> [f64; 2] {
    [x + w / 2.0, y + h / 2.0]
}

fn union(a: [f64; 4], b: [f64; 4]) -> [f64; 4] {
    let x = jmin(a[0], b[0]);
    let y = jmin(a[1], b[1]);
    [
        x,
        y,
        jmax(a[0] + a[2], b[0] + b[2]) - x,
        jmax(a[1] + a[3], b[1] + b[3]) - y,
    ]
}

/// `plainWords(text)`: lowercase, runs of anything but letters and digits as one space, trimmed.
pub fn plain_words(text: &str) -> String {
    NOT_WORD
        .replace_all(&text.to_lowercase(), " ")
        .trim()
        .to_string()
}

/// `markPlaced(box)`: a logo-sized box within MARK_EDGE of an edge.
pub fn mark_placed([x, y, w, h]: [f64; 4]) -> bool {
    if w > MARK_LINE_MOST[0] || h > MARK_LINE_MOST[1] {
        return false;
    }
    x + w <= MARK_EDGE || x >= 1.0 - MARK_EDGE || y + h <= MARK_EDGE || y >= 1.0 - MARK_EDGE
}

/// `subtitleLow(box)`: low and near the middle across.
pub fn subtitle_low(bx: [f64; 4]) -> bool {
    let [cx, cy] = middle_of(bx);
    cy >= SUBTITLE_LOW && (cx - 0.5).abs() <= SUBTITLE_CENTER
}

/// `cornerName(box)`: "top-left", "top", "bottom-right", ... (thirds), or "middle".
pub fn corner_name(bx: [f64; 4]) -> String {
    let [cx, cy] = middle_of(bx);
    let third = |value: f64| {
        if value < 1.0 / 3.0 {
            0
        } else if value < 2.0 / 3.0 {
            1
        } else {
            2
        }
    };
    let parts: Vec<&str> = [
        ["top", "", "bottom"][third(cy)],
        ["left", "", "right"][third(cx)],
    ]
    .into_iter()
    .filter(|part| !part.is_empty())
    .collect();
    if parts.is_empty() {
        "middle".into()
    } else {
        parts.join("-")
    }
}

/// `wordCount(text)`: the runs between spaces with a letter or digit in them.
pub fn word_count(text: &str) -> usize {
    text.split_whitespace()
        .filter(|word| WORDY.is_match(word))
        .count()
}

/// `hashKey(plain)`: FNV-1a over the code points, base 36, five characters.
fn hash_key(plain: &str) -> String {
    let mut hash: u32 = 2_166_136_261;
    for ch in plain.chars() {
        hash = (hash ^ ch as u32).wrapping_mul(16_777_619);
    }
    let mut digits = Vec::new();
    let mut rest = hash;
    loop {
        digits.push(std::char::from_digit(rest % 36, 36).unwrap_or('0'));
        rest /= 36;
        if rest == 0 {
            break;
        }
    }
    digits.iter().rev().take(5).collect()
}

/// `wordsKey(text)`: one key for a line's words, case and marks ignored.
pub fn words_key(text: &str) -> String {
    hash_key(&plain_words(text))
}

/// `tickKey(text)`: the same key with each run of digits as one "0".
pub fn tick_key(text: &str) -> String {
    hash_key(&DIGITS.replace_all(&plain_words(text), "0"))
}

/// `wordShaped(word)`: a word kino takes as a word (stroke texture read as "Iill" is not one).
pub fn word_shaped(word: &str) -> bool {
    let core = END_MARKS.replace_all(word, "").to_string();
    if NUMBER.is_match(&core) {
        let digits = DIGIT.find_iter(&core).count();
        return digits >= 2 && core.chars().any(|c| "0235689".contains(c));
    }
    if !JOINED.is_match(&core) {
        return false;
    }
    let letters: Vec<&str> = LETTER.find_iter(&core).map(|m| m.as_str()).collect();
    let all_latin = letters.iter().all(|letter| LATIN.is_match(letter));
    if letters.len() < 3 || (!VOWEL.is_match(&core) && all_latin) {
        return false;
    }
    let thin = core.chars().filter(|c| "Il1|!ijJ".contains(*c)).count();
    thin as f64 <= core.encode_utf16().count() as f64 / 2.0
}

/// `readsAsWords(text)`: a line with a word in it, not only stroke texture.
pub fn reads_as_words(text: &str) -> bool {
    text.split_whitespace().any(word_shaped)
}

/// `wordLines(read)`: each frame's readable-sized lines as
/// `[{t, lines: [[across, down, height, words, key, shaped, tick?]]}]`.
pub fn word_lines(read: &[&Value]) -> Value {
    let frames: Vec<Value> = read
        .iter()
        .map(|frame| {
            let mut lines: Vec<&Value> = frame
                .get("lines")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter(|line| {
                    is_box(line.get("box"))
                        && num(line["box"].get(3)) >= WORD_LINE_LEAST
                        && word_count(&text_of(line.get("s"))) > 0
                })
                .collect();
            lines.sort_by(|a, b| order(num(b["box"].get(3)) - num(a["box"].get(3))));
            let lines: Vec<Value> = lines
                .into_iter()
                .take(WORD_LINES_MOST)
                .map(|line| {
                    let bx = four(&line["box"]);
                    let [cx, cy] = middle_of(bx);
                    let s = text_of(line.get("s"));
                    let mut entry = vec![
                        json!(round2(cx)),
                        json!(round2(cy)),
                        json!(round3(bx[3])),
                        json!(word_count(&s)),
                        json!(words_key(&s)),
                        json!(u8::from(reads_as_words(&s))),
                    ];
                    if DIGIT.is_match(&s) {
                        entry.push(json!(tick_key(&s)));
                    }
                    Value::Array(entry)
                })
                .collect();
            let mut out = Map::new();
            if let Some(t) = frame.get("t") {
                out.insert("t".into(), t.clone());
            }
            out.insert("lines".into(), Value::Array(lines));
            Value::Object(out)
        })
        .collect();
    Value::Array(frames)
}

struct Place {
    words: String,
    said: String,
    at: [f64; 2],
    bx: [f64; 4],
    frames: usize,
    last: Option<f64>,
}

struct Stretch {
    key: String,
    from: f64,
    to: f64,
    bx: [f64; 4],
    words: String,
    next: Option<f64>,
}

/// `burnedTextFacts(frames)`: `{read, marks: [{where, box, words, frames}], subtitles: [{from, to,
/// box, words}], words}` for the lines read on a clip's frames.
pub fn burned_text_facts(frames: &Value) -> Value {
    let read: Vec<&Value> = frames
        .as_array()
        .into_iter()
        .flatten()
        .filter(|frame| frame.get("lines").is_some_and(Value::is_array))
        .collect();
    let mut places: Vec<Place> = Vec::new();
    let mut subtitles: Vec<Stretch> = Vec::new();
    for (index, frame) in read.iter().enumerate() {
        let t = frame.get("t").and_then(Value::as_f64);
        let lines = frame["lines"].as_array().map_or(&[][..], Vec::as_slice);
        let low: Vec<&Value> = lines
            .iter()
            .filter(|line| {
                line.get("box").is_some_and(Value::is_array)
                    && subtitle_low(four(&line["box"]))
                    && !plain_words(&text_of(line.get("s"))).is_empty()
            })
            .collect();
        for line in lines {
            if !is_box(line.get("box")) || subtitle_low(four(&line["box"])) {
                continue;
            }
            let words = plain_words(&text_of(line.get("s")));
            if words.is_empty() {
                continue;
            }
            let bx = four(&line["box"]);
            let [cx, cy] = middle_of(bx);
            let place = places.iter_mut().find(|entry| {
                entry.words == words && (entry.at[0] - cx).hypot(entry.at[1] - cy) <= SAME_PLACE
            });
            match place {
                Some(place) => {
                    place.bx = union(place.bx, bx);
                    if place.last != t {
                        place.frames += 1;
                        place.last = t;
                    }
                }
                None => places.push(Place {
                    words,
                    said: js_slice(text_of(line.get("s")).trim(), 60),
                    at: [cx, cy],
                    bx,
                    frames: 1,
                    last: t,
                }),
            }
        }
        if low.is_empty() {
            continue;
        }
        let said: Vec<String> = low
            .iter()
            .map(|line| text_of(line.get("s")).trim().to_string())
            .collect();
        let words = js_slice(&said.join(" "), 120);
        let bx = low
            .iter()
            .map(|line| four(&line["box"]))
            .reduce(union)
            .unwrap_or([f64::NAN; 4]);
        let key = plain_words(&words);
        match subtitles.last_mut() {
            Some(open) if open.key == key && open.next == t => {
                open.to = t.unwrap_or(f64::NAN);
                open.bx = union(open.bx, bx);
            }
            _ => subtitles.push(Stretch {
                key,
                from: t.unwrap_or(f64::NAN),
                to: t.unwrap_or(f64::NAN),
                bx,
                words,
                next: None,
            }),
        }
        if let Some(open) = subtitles.last_mut() {
            open.next = read
                .get(index + 1)
                .and_then(|next| next.get("t"))
                .and_then(Value::as_f64);
        }
    }
    let need = jmax(2.0, MARK_FRAMES * read.len() as f64);
    let mut kept: Vec<&Place> = places
        .iter()
        .filter(|place| place.frames as f64 >= need && mark_placed(place.bx))
        .collect();
    kept.sort_by_key(|place| std::cmp::Reverse(place.frames));
    let marks: Vec<Value> = kept
        .iter()
        .map(|place| {
            json!({"where": corner_name(place.bx), "box": place.bx.map(round3),
                   "words": place.said, "frames": place.frames})
        })
        .collect();
    let subtitles: Vec<Value> = subtitles
        .iter()
        .map(|sub| {
            json!({"from": round3(sub.from), "to": round3(sub.to), "box": sub.bx.map(round3),
                   "words": sub.words})
        })
        .collect();
    json!({"read": read.len(), "marks": marks, "subtitles": subtitles, "words": word_lines(&read)})
}

/// `wordSubtitles(burned)`: a clip's subtitles that read as words.
pub fn word_subtitles(burned: &Value) -> Vec<&Value> {
    burned
        .get("subtitles")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter(|sub| reads_as_words(&text_of(sub.get("words"))))
        .collect()
}

/// `subtitleRanges(burned)`: the file seconds where a subtitle shows, `[{from, to, box, words}]`,
/// each stretch widened by half a step (0.125 s at least) and touching ones joined.
pub fn subtitle_ranges(burned: &Value) -> Vec<Value> {
    let step = match burned.get("step") {
        Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
        Some(Value::String(s)) => s.trim().parse::<f64>().unwrap_or(0.0),
        Some(Value::Bool(true)) => 1.0,
        _ => 0.0,
    };
    let step = if step.is_nan() { 0.0 } else { step };
    let reach = jmax(0.125, step / 2.0);
    let mut ranges: Vec<Value> = Vec::new();
    for sub in word_subtitles(burned) {
        let (Some(from), Some(to)) = (
            sub.get("from").and_then(Value::as_f64),
            sub.get("to").and_then(Value::as_f64),
        ) else {
            continue;
        };
        if !from.is_finite() || !to.is_finite() || !sub.get("box").is_some_and(Value::is_array) {
            continue;
        }
        let from = jmax(0.0, round3(from - reach));
        let to = round3(to + reach);
        if let Some(last) = ranges.last_mut()
            && from <= num(last.get("to"))
        {
            last["to"] = json!(jmax(num(last.get("to")), to));
            last["box"] = json!(union(four(&last["box"]), four(&sub["box"])).map(round3));
            continue;
        }
        ranges.push(json!({"from": from, "to": to, "box": sub["box"].clone(), "words": sub["words"].clone()}));
    }
    ranges
}

/// `subtitlesIn(ranges, from, to)`: the ranges the file stretch [from, to] overlaps.
pub fn subtitles_in(ranges: &[Value], from: f64, to: f64) -> Vec<&Value> {
    ranges
        .iter()
        .filter(|range| num(range.get("from")) < to && num(range.get("to")) > from)
        .collect()
}

/// `cleanShift(ranges, from, to, bounds, most)`: the least shift (later is positive) that clears
/// every subtitle range, within `most` and inside `bounds`, or None.
pub fn clean_shift(
    ranges: &[Value],
    from: f64,
    to: f64,
    bounds: (f64, f64),
    most: f64,
) -> Option<f64> {
    let mut tries: Vec<f64> = vec![0.05, -0.05];
    for range in ranges {
        for shift in [
            round3(num(range.get("to")) - from + 0.02),
            round3(num(range.get("from")) - to - 0.02),
        ] {
            // A Set keeps one of each number (NaN once, 0 and -0 as one).
            if !tries
                .iter()
                .any(|seen| seen == &shift || (seen.is_nan() && shift.is_nan()))
            {
                tries.push(shift);
            }
        }
    }
    let mut clear: Vec<f64> = tries
        .into_iter()
        .filter(|shift| {
            shift.abs() <= most + 1e-9
                && from + shift >= bounds.0 - 1e-9
                && to + shift <= bounds.1 + 1e-9
                && subtitles_in(ranges, from + shift, to + shift).is_empty()
        })
        .collect();
    clear.sort_by(|a, b| {
        let by_size = a.abs() - b.abs();
        order(if by_size != 0.0 { by_size } else { b - a })
    });
    clear.first().copied()
}
