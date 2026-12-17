//! Where compose {footage} cuts (`engine/footage/cuts.js`): on word edges for speech, on the
//! music's beats for everything else. Every beat time comes from its index, never from adding a
//! rounded beat length again and again.

use super::input::{Word, num};
use super::{jmax, jmin, round, whole};
use serde_json::Value;

/// The beat grid of a song: {first, period, bpm, bar} in file seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Grid {
    pub first: f64,
    pub period: f64,
    pub bpm: f64,
    pub bar: i64,
}

/// `beatGrid(analysis)`: null without a steady beat.
pub fn beat_grid(analysis: Option<&Value>) -> Option<Grid> {
    let analysis = analysis?;
    let beats: Vec<f64> = analysis
        .get("beats")
        .and_then(Value::as_array)
        .map(|list| {
            list.iter()
                .map(|b| b.as_f64().unwrap_or(f64::NAN))
                .collect()
        })
        .unwrap_or_default();
    let period_ok = num(analysis, "period").is_some_and(|p| p > 0.0);
    if beats.len() < 4 || !period_ok {
        return None;
    }
    let count = beats.len() as f64;
    let (mut sum_x, mut sum_y, mut sum_xy, mut sum_xx) = (0.0, 0.0, 0.0, 0.0);
    for (index, time) in beats.iter().enumerate() {
        let index = index as f64;
        sum_x += index;
        sum_y += time;
        sum_xy += index * time;
        sum_xx += index * index;
    }
    let period = (count * sum_xy - sum_x * sum_y) / (count * sum_xx - sum_x * sum_x);
    let first = (sum_y - period * sum_x) / count;
    let mut strength = [0.0f64; 4];
    for onset in analysis
        .get("onsets")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        let time = num(onset, "time").unwrap_or(f64::NAN);
        let index = whole((time - first) / period);
        if index.is_nan() || index < 0.0 || (first + index * period - time).abs() > 0.07 {
            continue;
        }
        let weight = onset
            .get("low")
            .filter(|v| !v.is_null())
            .or_else(|| onset.get("strength").filter(|v| !v.is_null()))
            .map_or(1.0, |v| v.as_f64().unwrap_or(f64::NAN));
        strength[(index as i64 % 4) as usize] += weight;
    }
    let most = strength.iter().copied().fold(f64::NEG_INFINITY, jmax);
    let bar = strength
        .iter()
        .position(|&s| s == most)
        .map_or(-1, |i| i as i64);
    Some(Grid {
        first,
        period,
        bpm: whole((60.0 / period) * 100.0) / 100.0,
        bar,
    })
}

pub fn beat_at(grid: &Grid, index: i64) -> f64 {
    grid.first + index as f64 * grid.period
}

pub fn beat_index(grid: &Grid, time: f64, up: bool) -> i64 {
    let exact = (time - grid.first) / grid.period;
    if up {
        (exact - 1e-6).ceil() as i64
    } else {
        whole(exact) as i64
    }
}

pub fn bar_at_or_after(grid: &Grid, time: f64) -> f64 {
    let mut index = beat_index(grid, time, true);
    while (index - grid.bar).rem_euclid(4) != 0 {
        index += 1;
    }
    beat_at(grid, index)
}

/// The music laid under an edit: the song plays from file time `offset` at edit time `start`.
#[derive(Debug, Clone, Copy)]
pub struct EditBeats {
    pub grid: Grid,
    pub offset: f64,
    pub start: f64,
}

impl EditBeats {
    pub fn new(grid: Grid, offset: f64, start: f64) -> Self {
        Self {
            grid,
            offset,
            start,
        }
    }
    fn to_edit(self, file: f64) -> f64 {
        file - self.offset + self.start
    }
    fn to_file(self, edit: f64) -> f64 {
        edit - self.start + self.offset
    }
    pub fn at(&self, index: i64) -> f64 {
        round(self.to_edit(beat_at(&self.grid, index)))
    }
    pub fn index(&self, time: f64, up: bool) -> i64 {
        beat_index(&self.grid, self.to_file(time), up)
    }
    pub fn next(&self, time: f64) -> f64 {
        round(self.to_edit(beat_at(
            &self.grid,
            beat_index(&self.grid, self.to_file(time), true),
        )))
    }
    pub fn nearest(&self, time: f64) -> f64 {
        round(self.to_edit(beat_at(
            &self.grid,
            beat_index(&self.grid, self.to_file(time), false),
        )))
    }
    pub fn is_downbeat(&self, index: i64) -> bool {
        (index - self.grid.bar).rem_euclid(4) == 0
    }
    pub fn period(&self) -> f64 {
        self.grid.period
    }
}

pub const IMPACT_LEAST: f64 = 0.5;
const EARLY_FRAMES: f64 = 2.0;
const SLIDE: f64 = 1.0;

/// A strong song hit in edit seconds.
#[derive(Debug, Clone, Copy)]
pub struct Hit {
    pub at: f64,
    pub strength: Option<f64>,
}

/// What `snapToImpact` reads.
pub struct SnapAsk<'a> {
    pub cut: f64,
    pub start: f64,
    pub in_: f64,
    pub room_end: f64,
    pub impacts: &'a [&'a Value],
    pub hits: &'a [Hit],
    pub low: f64,
    pub high: f64,
    pub reach: f64,
    pub frame: f64,
    pub clip_frame: f64,
    pub hold: f64,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Snap {
    pub at: f64,
    pub in_: f64,
    pub impact: f64,
    pub hit: f64,
    pub early: f64,
}

/// `snapToImpact`: where a cut moves so the outgoing shot's impact lands on a song hit.
pub fn snap_to_impact(ask: &SnapAsk, carry: impl Fn(f64, f64) -> f64) -> Option<Snap> {
    let mut best: Option<(Snap, f64, f64, f64)> = None;
    for impact in ask.impacts {
        if let Some(kind) = impact.get("kind")
            && kind.as_str() != Some("impact")
        {
            continue;
        }
        let confidence = num(impact, "confidence").unwrap_or(f64::NAN);
        let t = num(impact, "t");
        if !(confidence >= IMPACT_LEAST) || t.is_none_or(|t| !t.is_finite()) {
            continue;
        }
        let t = t.unwrap_or(f64::NAN);
        let frames = if impact.get("how").and_then(Value::as_str) == Some("frame") {
            jmax(1.0, jmin(4.0, num(impact, "frames").unwrap_or(1.0)))
        } else {
            jmax(1.0, whole(ask.hold))
        };
        for hit in ask.hits {
            let at = round(hit.at + frames * ask.clip_frame);
            if at < ask.low - 1e-6
                || at > ask.high + 1e-6
                || (at - ask.cut).abs() > ask.reach + 1e-6
            {
                continue;
            }
            let wanted = t - (hit.at - ask.start);
            let new_in = round(jmin(jmax(wanted, ask.in_), ask.in_ + SLIDE));
            let early = round((new_in - wanted) / ask.frame);
            if early < -1e-3 || early > EARLY_FRAMES + 1e-3 {
                continue;
            }
            if new_in + (at - ask.start) > ask.room_end + 1e-6 {
                continue;
            }
            let score = whole(confidence * hit.strength.unwrap_or(1.0) * 20.0) / 20.0;
            let candidate = Snap {
                at,
                in_: new_in,
                impact: t,
                hit: round(hit.at),
                early: jmax(0.0, whole(early * 10.0) / 10.0),
            };
            let carried = carry(new_in, at);
            let moved = (at - ask.cut).abs();
            let better = match &best {
                None => true,
                Some((_, b_score, b_carry, b_move)) => {
                    score > *b_score
                        || (score == *b_score
                            && (carried > *b_carry
                                || (carried == *b_carry && moved < b_move - 1e-6)))
                }
            };
            if better {
                best = Some((candidate, score, carried, moved));
            }
        }
    }
    best.map(|(snap, ..)| snap)
}

// ---- words ---------------------------------------------------------------------------------

/// `END.test(text)`: ends with . ? ! or an ellipsis, then any closing quotes or brackets.
pub fn ends_sentence(text: &str) -> bool {
    let trimmed = text.trim_end_matches(['"', '\u{201d}', '\'', ')', ']']);
    trimmed.ends_with(['.', '?', '!', '\u{2026}'])
}

pub fn is_filler(text: &str) -> bool {
    let letters: String = text
        .to_lowercase()
        .chars()
        .filter(|c| c.is_ascii_lowercase())
        .collect();
    matches!(
        letters.as_str(),
        "um" | "uh" | "erm" | "hmm" | "mm" | "ah" | "er"
    )
}

/// One sentence of a transcript; `words` are indexes into the list given.
#[derive(Debug, Clone)]
pub struct Sentence {
    pub start: f64,
    pub end: f64,
    pub words: Vec<usize>,
    pub text: String,
    pub complete: bool,
    pub pause_after: f64,
    pub pause_before: f64,
}

/// JS `/\s/`.
pub fn js_space(c: char) -> bool {
    c.is_whitespace() || c == '\u{feff}'
}

/// `text.replace(/\s+([,.?!…])/g, "$1").trim()`.
fn tidy(text: &str) -> String {
    let chars: Vec<char> = text.chars().collect();
    let mut out = String::new();
    let mut index = 0;
    while index < chars.len() {
        if js_space(chars[index]) {
            let mut end = index;
            while end < chars.len() && js_space(chars[end]) {
                end += 1;
            }
            if end < chars.len() && matches!(chars[end], ',' | '.' | '?' | '!' | '\u{2026}') {
                index = end;
                continue;
            }
            out.extend(&chars[index..end]);
            index = end;
            continue;
        }
        out.push(chars[index]);
        index += 1;
    }
    out.trim_matches(js_space).to_string()
}

/// `sentences(words)`: indexes refer to `words`.
pub fn sentences(words: &[Word]) -> Vec<Sentence> {
    let gap = 0.7;
    let list: Vec<usize> = (0..words.len())
        .filter(|&i| !words[i].unclear && !words[i].text.trim_matches(js_space).is_empty())
        .collect();
    let mut found: Vec<Sentence> = Vec::new();
    let mut open: Option<(f64, f64, Vec<usize>)> = None;
    for (place, &index) in list.iter().enumerate() {
        let word = &words[index];
        let entry = open.get_or_insert((word.start, word.end, Vec::new()));
        entry.2.push(index);
        entry.1 = word.end;
        let next = list.get(place + 1).map(|&n| &words[n]);
        let pause = next.map_or(f64::INFINITY, |next| next.start - word.end);
        if next.is_none() || ends_sentence(&word.text) || pause >= gap {
            let (start, end, members) = open.take().unwrap_or_default();
            let joined = members
                .iter()
                .map(|&i| words[i].text.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let pause_before = found.last().map_or(start, |last| start - last.end);
            found.push(Sentence {
                start,
                end,
                words: members,
                text: tidy(&joined),
                complete: ends_sentence(&word.text) || pause >= 1.2,
                pause_after: pause,
                pause_before,
            });
        }
    }
    found
}

/// `speechSpan(first, last, all)`: `first` and `last` are indexes into `all`.
pub fn speech_span(first: usize, last: usize, all: &[Word]) -> (f64, f64) {
    let (before, after) = (0.12, 0.16);
    let previous = if first > 0 { all.get(first - 1) } else { None };
    let next = all.get(last + 1);
    let (head, tail) = (&all[first], &all[last]);
    let room_before = previous.map_or(before, |p| head.start - p.end);
    let room_after = next.map_or(after, |n| n.start - tail.end);
    let mut start = head.start - jmax(0.03, jmin(jmin(before, room_before / 2.0), 0.2));
    if let Some(cut) = head.cut
        && cut.is_finite()
        && cut < head.start
        && cut >= head.start - 0.2
        && previous.is_none_or(|p| cut >= p.end)
    {
        start = jmin(start, cut);
    }
    let end = tail.end + jmax(0.03, jmin(jmin(after, room_after / 2.0), 0.2));
    (round(jmax(0.0, start)), round(end))
}
