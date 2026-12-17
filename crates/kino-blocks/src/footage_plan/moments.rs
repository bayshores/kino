//! Which stretches of the footage are worth showing (`engine/footage/moments.js`). Each moment
//! gets a hook, flow and value score from 0 to 100, and their mix.

use super::cuts::{is_filler, sentences, speech_span};
use super::input::{Clip, Sample, Word};
use super::json::J;
use super::{jmax, jmin, max_of, min_of, order, round, whole};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::atomic::{AtomicUsize, Ordering as Atomic};

pub const KEEP_BAR: f64 = 45.0;

const STOP: &[&str] = &[
    "a", "an", "and", "are", "as", "at", "be", "been", "but", "by", "can", "could", "did", "do",
    "does", "for", "from", "had", "has", "have", "he", "her", "his", "how", "i", "if", "in",
    "into", "is", "it", "its", "just", "like", "me", "my", "no", "not", "now", "of", "on", "or",
    "our", "out", "so", "some", "than", "that", "the", "their", "them", "then", "there", "these",
    "they", "this", "to", "too", "up", "us", "was", "we", "were", "what", "when", "where", "which",
    "who", "why", "will", "with", "would", "you", "your", "yeah", "okay", "oh", "well", "also",
    "very", "really", "get", "got", "go", "going", "gonna", "one", "two",
];
const HOOK_WORDS: &[&str] = &[
    "best",
    "worst",
    "never",
    "always",
    "first",
    "only",
    "secret",
    "finally",
    "insane",
    "crazy",
    "lowkey",
    "literally",
    "imagine",
    "free",
    "win",
    "won",
    "winner",
    "biggest",
    "fastest",
    "easiest",
    "proof",
    "truth",
    "mistake",
    "why",
    "how",
];

/// The runs of ASCII word characters in a text, lowercased: what `\b...\b` sees.
fn word_runs(text: &str) -> Vec<String> {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
        .filter(|run| !run.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

fn has_hook_word(text: &str) -> bool {
    word_runs(text)
        .iter()
        .any(|run| HOOK_WORDS.contains(&run.as_str()))
}

/// `isSwearing(text)`.
pub fn is_swearing(text: &str) -> bool {
    word_runs(text).iter().any(|run| {
        ["fuck", "shit", "bitch", "piss", "motherfuck"]
            .iter()
            .any(|stem| run.starts_with(stem))
            || [
                "damn", "ass", "asshole", "bastard", "crap", "dick", "cunt", "wtf",
            ]
            .contains(&run.as_str())
    })
}

fn clamp(value: f64, low: f64, high: f64) -> f64 {
    jmin(high, jmax(low, value))
}

/// `String(text).toLowerCase().match(/[a-z0-9']+/g)`.
fn words(text: &str) -> Vec<String> {
    text.to_lowercase()
        .split(|c: char| !(c.is_ascii_lowercase() || c.is_ascii_digit() || c == '\''))
        .filter(|run| !run.is_empty())
        .map(str::to_string)
        .collect()
}

static NEXT_ID: AtomicUsize = AtomicUsize::new(1);

/// A new identity, as a new JS object has.
pub fn new_id() -> usize {
    NEXT_ID.fetch_add(1, Atomic::Relaxed)
}

/// One scored moment; `id` stands for the JS object's identity (a copy gets a new one).
#[derive(Debug, Clone)]
pub struct Moment {
    pub id: usize,
    pub clip: String,
    pub kind: String,
    pub in_: f64,
    pub out: f64,
    pub text: Option<String>,
    pub words: Option<Vec<Word>>,
    pub until: Option<f64>,
    pub hook: f64,
    pub flow: f64,
    pub value: f64,
    pub score: f64,
    pub face: Option<f64>,
    pub motion: Option<f64>,
    pub text_lines: Option<f64>,
    pub dark: Option<bool>,
    pub why: String,
}

pub type M = Rc<Moment>;

impl Moment {
    /// A copy with a new identity (`{...moment}`).
    pub fn copy(&self) -> Moment {
        Moment {
            id: new_id(),
            ..self.clone()
        }
    }

    pub fn is_dark(&self) -> bool {
        self.dark == Some(true)
    }

    pub fn to_json(&self) -> J {
        let mut pairs: Vec<(String, J)> = vec![
            ("clip".into(), J::from(self.clip.as_str())),
            ("kind".into(), J::from(self.kind.as_str())),
            ("in".into(), J::Num(self.in_)),
            ("out".into(), J::Num(self.out)),
        ];
        if let Some(text) = &self.text {
            pairs.push(("text".into(), J::from(text.as_str())));
        }
        if let Some(list) = &self.words {
            pairs.push((
                "words".into(),
                J::Arr(list.iter().map(|word| J::from(&word.raw)).collect()),
            ));
        }
        if let Some(until) = self.until {
            pairs.push(("until".into(), J::Num(until)));
        }
        pairs.push(("hook".into(), J::Num(self.hook)));
        pairs.push(("flow".into(), J::Num(self.flow)));
        pairs.push(("value".into(), J::Num(self.value)));
        pairs.push(("score".into(), J::Num(self.score)));
        pairs.push(("face".into(), J::from(self.face)));
        if let Some(motion) = self.motion {
            pairs.push(("motion".into(), J::Num(motion)));
        }
        if let Some(lines) = self.text_lines {
            pairs.push(("textLines".into(), J::Num(lines)));
        }
        if let Some(dark) = self.dark {
            pairs.push(("dark".into(), J::Bool(dark)));
        }
        pairs.push(("why".into(), J::from(self.why.as_str())));
        J::Obj(pairs)
    }
}

/// `topicWords(transcripts)`.
pub fn topic_words(clips: &[&Clip]) -> HashSet<String> {
    let mut counts: Vec<(String, usize)> = Vec::new();
    for clip in clips {
        for word in clip.words.iter().flatten() {
            for token in words(&word.text) {
                if token.encode_utf16().count() < 4 || STOP.contains(&token.as_str()) {
                    continue;
                }
                match counts.iter_mut().find(|(name, _)| *name == token) {
                    Some(entry) => entry.1 += 1,
                    None => counts.push((token, 1)),
                }
            }
        }
    }
    counts
        .into_iter()
        .filter(|(_, count)| *count >= 2)
        .map(|(token, _)| token)
        .collect()
}

/// `samplesIn(clip, from, to)`.
pub fn samples_in(clip: &Clip, from: f64, to: f64) -> Vec<&Sample> {
    clip.samples
        .iter()
        .filter(|s| s.t >= from - 1e-6 && s.t <= to + 1e-6)
        .collect()
}

fn big_face(face: &[f64; 4]) -> bool {
    face[2] * face[3] >= 0.004
}

/// `faceShare(clip, from, to)`.
pub fn face_share(clip: &Clip, from: f64, to: f64) -> Option<f64> {
    let measured: Vec<&Sample> = samples_in(clip, from, to)
        .into_iter()
        .filter(|s| s.faces.is_some())
        .collect();
    if measured.is_empty() {
        return None;
    }
    let with_face = measured
        .iter()
        .filter(|s| s.faces.iter().flatten().any(big_face))
        .count();
    Some(with_face as f64 / measured.len() as f64)
}

/// A marked subject: center and box in fractions of the frame.
#[derive(Debug, Clone, Copy)]
pub struct Marked {
    pub center: [f64; 2],
    pub bx: [f64; 4],
}

/// `markedSubject(clip, from, to)`.
pub fn marked_subject(clip: &Clip, from: f64, to: f64) -> Option<Marked> {
    let marks: Vec<_> = clip
        .subjects
        .iter()
        .filter(|m| m.at >= from - 0.5 && m.at <= to + 0.5)
        .collect();
    if marks.is_empty() {
        return None;
    }
    let left = min_of(marks.iter().map(|m| m.bx[0])) / 100.0;
    let top = min_of(marks.iter().map(|m| m.bx[1])) / 100.0;
    let right = max_of(marks.iter().map(|m| m.bx[0] + m.bx[2])) / 100.0;
    let bottom = max_of(marks.iter().map(|m| m.bx[1] + m.bx[3])) / 100.0;
    Some(Marked {
        center: [(left + right) / 2.0, (top + bottom) / 2.0],
        bx: [left, top, right - left, bottom - top],
    })
}

/// `faceCenter(clip, from, to)`.
pub fn face_center(clip: &Clip, from: f64, to: f64) -> Option<[f64; 2]> {
    let boxes: Vec<[f64; 4]> = samples_in(clip, from, to)
        .into_iter()
        .filter_map(|s| s.faces.as_ref())
        .flat_map(|faces| faces.iter().filter(|f| big_face(f)).copied())
        .collect();
    if boxes.is_empty() {
        return None;
    }
    let (mut x, mut y, mut weight) = (0.0, 0.0, 0.0);
    for [left, top, w, h] in boxes {
        let size = w * h;
        x += (left + w / 2.0) * size;
        y += (top + h / 2.0) * size;
        weight += size;
    }
    Some([x / weight, y / weight])
}

fn mean(values: &[f64]) -> f64 {
    if values.is_empty() {
        0.0
    } else {
        values.iter().sum::<f64>() / values.len() as f64
    }
}

/// JS `list.reduce((sum, value) => sum + value, 0)`.
fn total(values: impl IntoIterator<Item = f64>) -> f64 {
    values.into_iter().fold(0.0, |sum, value| sum + value)
}

/// `speechMoments(clip, topic)`.
pub fn speech_moments(clip: &Clip, topic: &HashSet<String>) -> Vec<Moment> {
    let Some(all_words) = clip.words.as_ref().filter(|list| !list.is_empty()) else {
        return Vec::new();
    };
    let all: Vec<Word> = all_words.iter().filter(|w| !w.unclear).cloned().collect();
    let end = clip.out.unwrap_or(f64::INFINITY);
    let slack = if clip.duration.is_finite() && end >= clip.duration - 1e-3 {
        0.05
    } else {
        1e-6
    };
    let list: Vec<_> = sentences(&all)
        .into_iter()
        .filter(|s| s.start >= clip.in_.unwrap_or(0.0) - 1e-6 && s.end <= end + slack)
        .collect();
    let mut found = Vec::new();
    let mut index = 0;
    while index < list.len() {
        let mut sentence = list[index].clone();
        if sentence.words.len() <= 2
            && let Some(next) = list.get(index + 1)
            && next.start - sentence.end < 0.6
        {
            let mut joined = next.clone();
            joined.start = sentence.start;
            joined.words = sentence
                .words
                .iter()
                .chain(next.words.iter())
                .copied()
                .collect();
            joined.text = format!("{} {}", sentence.text, next.text);
            joined.pause_before = sentence.pause_before;
            sentence = joined;
            index += 1;
        }
        index += 1;
        if is_swearing(&sentence.text) {
            continue;
        }
        // speechScores
        let tokens = words(&sentence.text);
        let count = tokens.len();
        let fillers = sentence
            .words
            .iter()
            .filter(|&&i| is_filler(&all[i].text))
            .count();
        let mut hook: f64 = 20.0;
        if sentence.text.contains('?') {
            hook += 25.0;
        }
        if has_hook_word(&sentence.text) {
            hook += 30.0;
        }
        if sentence.text.chars().any(|c| c.is_ascii_digit()) {
            hook += 10.0;
        }
        if sentence.text.contains('!') {
            hook += 10.0;
        }
        if (3..=12).contains(&count) {
            hook += 15.0;
        }
        let mut flow: f64 = 10.0;
        if sentence.complete {
            flow += 40.0;
        }
        if sentence.pause_before >= 0.25 {
            flow += 30.0;
        }
        if fillers == 0 {
            flow += 20.0;
        }
        if count < 2 {
            flow -= 30.0;
        }
        let topical = tokens.iter().filter(|t| topic.contains(*t)).count() as f64;
        let face = face_share(clip, sentence.start, sentence.end);
        let length = sentence.end - sentence.start;
        let mut value = 15.0 + jmin(40.0, topical * 15.0);
        match face {
            Some(face) => value += 25.0 * face,
            None => value += 10.0,
        }
        let lit = samples_in(clip, sentence.start, sentence.end);
        if !lit.is_empty() && total(lit.iter().map(|s| s.luma)) / (lit.len() as f64) < 0.15 {
            value -= 20.0;
        }
        if (1.2..=8.0).contains(&length) {
            value += 20.0;
        }
        let (hook, flow, value) = (
            clamp(hook, 0.0, 100.0),
            clamp(flow, 0.0, 100.0),
            clamp(value, 0.0, 100.0),
        );
        let first = sentence.words[0];
        let last = *sentence.words.last().unwrap_or(&first);
        let (span_in, span_out) = speech_span(first, last, &all);
        let score = whole(0.4 * hook + 0.3 * flow + 0.3 * value);
        let why: Vec<&str> = [
            if hook >= 60.0 { "a hook line" } else { "" },
            if sentence.complete {
                "a whole sentence"
            } else {
                ""
            },
            if face.is_some_and(|f| f > 0.5) {
                "on a face"
            } else {
                ""
            },
        ]
        .into_iter()
        .filter(|s| !s.is_empty())
        .collect();
        found.push(Moment {
            id: new_id(),
            clip: clip.key.clone(),
            kind: "speech".into(),
            in_: span_in,
            out: span_out,
            text: Some(sentence.text.clone()),
            words: Some(sentence.words.iter().map(|&i| all[i].clone()).collect()),
            until: None,
            hook: whole(hook),
            flow: whole(flow),
            value: whole(value),
            score,
            face,
            motion: None,
            text_lines: None,
            dark: None,
            why: if why.is_empty() {
                "speech".into()
            } else {
                why.join(", ")
            },
        });
    }
    found
}

struct Visual {
    hook: f64,
    flow: f64,
    value: f64,
    face: Option<f64>,
    dark: bool,
    motion: Option<f64>,
    text_lines: Option<f64>,
}

fn visual_scores(clip: &Clip, from: f64, to: f64) -> Visual {
    let list = samples_in(clip, from, to);
    if list.is_empty() {
        return Visual {
            hook: 40.0,
            flow: 50.0,
            value: 45.0,
            face: None,
            dark: false,
            motion: None,
            text_lines: None,
        };
    }
    let luma = mean(&list.iter().map(|s| s.luma).collect::<Vec<_>>());
    let motions: Vec<f64> = list
        .iter()
        .map(|s| s.motion.unwrap_or(s.change * 3.0))
        .filter(|v| v.is_finite())
        .collect();
    let motion = mean(&motions);
    let peak = motions.iter().copied().fold(0.0, jmax);
    let spread = mean(
        &motions
            .iter()
            .map(|v| (v - motion).powi(2))
            .collect::<Vec<_>>(),
    )
    .sqrt();
    let face = face_share(clip, from, to);
    let measured_text: Vec<f64> = list
        .iter()
        .filter_map(|s| s.text.map(|n| n as f64))
        .collect();
    let text_lines = if measured_text.is_empty() {
        0.0
    } else {
        mean(&measured_text)
    };
    let frozen = mean(&list.iter().map(|s| s.change).collect::<Vec<_>>()) < 0.003 && motion < 0.01;
    let dark = luma < 0.11;
    let mut hook = 20.0 + 45.0 * clamp(peak / 0.35, 0.0, 1.0) + 35.0 * face.unwrap_or(0.0);
    let mut flow = 30.0
        + 35.0
        + 20.0 * clamp(1.0 - spread / 0.25, 0.0, 1.0)
        + if frozen { -25.0 } else { 15.0 };
    let mut value = 20.0
        + 35.0 * face.unwrap_or(0.2)
        + 20.0 * clamp(text_lines / 4.0, 0.0, 1.0)
        + if motion > 0.015 && motion < 0.6 {
            20.0
        } else {
            5.0
        };
    if dark {
        hook -= 30.0;
        flow -= 30.0;
        value -= 30.0;
    }
    Visual {
        hook: clamp(hook, 0.0, 100.0),
        flow: clamp(flow, 0.0, 100.0),
        value: clamp(value, 0.0, 100.0),
        face,
        dark,
        motion: Some(motion),
        text_lines: Some(text_lines),
    }
}

/// `visualMoments(clip, {length, most})`.
pub fn visual_moments(clip: &Clip, length: f64, most: usize) -> Vec<Moment> {
    let from = clip.in_.unwrap_or(0.0);
    let to = jmin(clip.out.unwrap_or(clip.duration), clip.duration);
    if clip.kind == "picture" {
        return vec![Moment {
            id: new_id(),
            clip: clip.key.clone(),
            kind: "visual".into(),
            in_: 0.0,
            out: jmax(1.0, to - from),
            text: None,
            words: None,
            until: None,
            hook: 40.0,
            flow: 70.0,
            value: 55.0,
            score: 55.0,
            face: None,
            motion: None,
            text_lines: None,
            dark: None,
            why: "a picture".into(),
        }];
    }
    let base = if clip.shots.is_empty() {
        vec![(0.0, clip.duration)]
    } else {
        clip.shots.clone()
    };
    let shots: Vec<(f64, f64)> = base
        .into_iter()
        .map(|(start, end)| (jmax(start, from), jmin(end, to)))
        .filter(|(start, end)| end - start >= 0.6)
        .collect();
    let mut windows: Vec<Moment> = Vec::new();
    for (shot_start, shot_end) in shots {
        let span = shot_end - shot_start;
        let size = jmin(length, span);
        let step = jmax(0.5, size / 2.0);
        let mut start = shot_start;
        while start + size <= shot_end + 1e-6 {
            let a = if start == shot_start {
                start + if shot_start > 0.0 { 0.15 } else { 0.0 }
            } else {
                start
            };
            let b = jmin(
                start + size,
                shot_end
                    - if shot_end < clip.duration - 0.05 {
                        0.15
                    } else {
                        0.0
                    },
            );
            if b - a >= 0.5 {
                let scores = visual_scores(clip, a, b);
                let score = whole(0.35 * scores.hook + 0.3 * scores.flow + 0.35 * scores.value);
                let motion = scores.motion.unwrap_or(0.0);
                let lines = scores.text_lines.unwrap_or(0.0);
                let why: Vec<&str> = [
                    if scores.face.is_some_and(|f| f > 0.5) {
                        "a face"
                    } else {
                        ""
                    },
                    if motion > 0.2 { "movement" } else { "" },
                    if lines >= 3.0 { "a screen" } else { "" },
                ]
                .into_iter()
                .filter(|s| !s.is_empty())
                .collect();
                let until = if shot_end < clip.duration - 0.05 {
                    shot_end - 0.15
                } else {
                    shot_end
                };
                windows.push(Moment {
                    id: new_id(),
                    clip: clip.key.clone(),
                    kind: "visual".into(),
                    in_: round(a),
                    out: round(b),
                    text: None,
                    words: None,
                    until: Some(round(until)),
                    hook: whole(scores.hook),
                    flow: whole(scores.flow),
                    value: whole(scores.value),
                    score,
                    face: scores.face,
                    motion: Some(motion),
                    text_lines: Some(lines),
                    dark: Some(scores.dark),
                    why: if why.is_empty() {
                        "a steady shot".into()
                    } else {
                        why.join(", ")
                    },
                });
            }
            start += step;
        }
    }
    let mut usable: Vec<Moment> = windows.into_iter().filter(|w| !w.is_dark()).collect();
    usable.sort_by(|a, b| {
        let diff = b.score - a.score;
        order(if diff != 0.0 && !diff.is_nan() {
            diff
        } else {
            a.in_ - b.in_
        })
    });
    let mut kept: Vec<Moment> = Vec::new();
    let overlaps = |kept: &[Moment], w: &Moment| {
        kept.iter()
            .any(|o| w.in_ < o.out + 1.0 && w.out > o.in_ - 1.0)
    };
    let part = (to - from) / most as f64;
    for index in 0..most {
        let index = index as f64;
        let best = usable.iter().find(|w| {
            w.in_ >= from + index * part - 1e-6
                && w.in_ < from + (index + 1.0) * part
                && !overlaps(&kept, w)
        });
        if let Some(best) = best
            && best.score >= KEEP_BAR - 10.0
        {
            kept.push(best.clone());
        }
    }
    for window in &usable {
        if kept.len() >= most {
            break;
        }
        if !overlaps(&kept, window) {
            kept.push(window.clone());
        }
    }
    kept.sort_by(|a, b| order(a.in_ - b.in_));
    kept
}

/// `rankMoments(clips)`: with `mute`, every clip as if it had no words.
pub fn rank_moments(clips: &[Clip], mute: bool) -> Vec<M> {
    let muted: Vec<Clip>;
    let list: &[Clip] = if mute {
        muted = clips
            .iter()
            .map(|clip| Clip {
                words: None,
                ..clip.clone()
            })
            .collect();
        &muted
    } else {
        clips
    };
    let topic = topic_words(&list.iter().collect::<Vec<_>>());
    let mut moments: Vec<M> = Vec::new();
    for clip in list {
        let speech = speech_moments(clip, &topic);
        let quiet: Vec<Moment> = visual_moments(clip, 3.0, if speech.is_empty() { 8 } else { 4 })
            .into_iter()
            .filter(|m| !speech.iter().any(|s| m.in_ < s.out && m.out > s.in_))
            .collect();
        moments.extend(speech.into_iter().map(Rc::new));
        moments.extend(quiet.into_iter().map(Rc::new));
    }
    moments
}

/// `openingMoment(moments)`.
pub fn opening_moment(moments: &[M]) -> Option<M> {
    let usable: Vec<&M> = moments.iter().filter(|m| !m.is_dark()).collect();
    let best = |mut list: Vec<&M>| -> Option<M> {
        list.sort_by(|a, b| {
            let diff = b.hook - a.hook;
            order(if diff != 0.0 && !diff.is_nan() {
                diff
            } else {
                b.score - a.score
            })
        });
        list.first().map(|m| Rc::clone(m))
    };
    let face = |m: &M| m.face.unwrap_or(0.0);
    best(
        usable
            .iter()
            .copied()
            .filter(|m| m.kind == "speech" && face(m) >= 0.3 && m.hook >= 50.0)
            .collect(),
    )
    .or_else(|| {
        best(
            usable
                .iter()
                .copied()
                .filter(|m| m.kind == "speech" && m.hook >= 55.0)
                .collect(),
        )
    })
    .or_else(|| best(usable.iter().copied().filter(|m| face(m) >= 0.5).collect()))
    .or_else(|| best(usable.clone()))
}
