//! Keep-line fuzzy matching, non-destructive line gating (`Line mute`/`Line up`/`Line down`),
//! shared-bed LUFS music leveling, beat/downbeat/section-cue return timing, and peak-cap receipt updates.
//!
//! Ported 1:1 from `engine/keepLine.js` and `engine/keepLineMix.js`.

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_anim::{hidden_ranges, media_playback_range, media_sound_time, volume_at, MediaPlaybackRange};
use kino_schema::{Animation, Cue, Document, Layer, LayerRole, LayerType, Scene};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::beats::{bar_lines, BeatAnalysis};
use crate::captions::{apply_add_captions, AddCaptionsOp, CaptionsReport, SubtitleFormat, TextMeasurer};
use crate::common::{
    anim_duration, anim_from_volume, anim_to_volume, audible_ranges, churn_run, db_from_volume,
    fit_music_head, make_volume_anim, power_sum, round1, round2, round3, signed_str,
};
use crate::mix::{
    apply_duck_audio, earlier_dips, energy_mean, heard_loudness, leveled_voice, lift_cap,
    line_evening, line_over_music, line_ways, loudest_heard, loudness_over, noise_under,
    section_cues, ways_text, without_dips, DuckAudioOp, DuckAudioReceipt, LineOverMusicInput,
    LineOverMusicResult, LineWaysResult, LoudnessCurve, BED_VOLUME, DIP_FLOOR, DUCK_FADE_DOWN,
    DUCK_NAME_DOWN, DUCK_NAME_UP, EVEN_RAMP, FIT_NAME_IN, FIT_NAME_OUT, GAIN_STAGE_MAX_DB,
    JOIN_MAX_GAP, LINE_EVEN_LU, LINE_OVER_BED, LOUD_LUFS, MAX_LEVEL_DB, RAMP_MIN,
    VOICE_TARGET_LUFS,
};
use crate::speech::{
    caption_words_from_speech, check_speech_layer, sound_moments, speech_pieces, speech_words,
    without_glued_tag, CaptionWord, SoundEvent, TimeSpan, Transcript, TranscriptWord, LINE_SURE,
    LOW_CONFIDENCE, SOUND_SURE,
};
use crate::AudioPlanError;

// ---------------------------------------------------------------- Constants

pub const LINE_MUTE_NAME: &str = "Line mute";
pub const LINE_UP_NAME: &str = "Line up";
pub const LINE_DOWN_NAME: &str = "Line down";
pub const SOUND_UP_NAME: &str = "Sound up";
pub const SOUND_DOWN_NAME: &str = "Sound down";
pub const LINE_LEVEL_NAME: &str = "Line level";

pub const LINE_NAMES: [&str; 6] = [
    LINE_MUTE_NAME,
    LINE_UP_NAME,
    LINE_DOWN_NAME,
    SOUND_UP_NAME,
    SOUND_DOWN_NAME,
    LINE_LEVEL_NAME,
];

pub const DEFAULT_DIP: f64 = 0.7;

const UP_PAD: f64 = 0.08;
const DOWN_PAD: f64 = 0.12;
const SHORTEST: f64 = 0.001;
const CAPTION_GAP: f64 = 2.0 / 30.0;
const AROUND: f64 = 2.0;
const MIN_RELEASE: f64 = RAMP_MIN;
const HIT_IN: f64 = 0.03;
const SECTION_REACH: f64 = 1.0;
const RISE_WINDOW: f64 = 0.4;
const BED_LOWEST: f64 = -40.0;
const RUN_GAP: f64 = 0.3;

fn fail(message: impl Into<String>) -> AudioPlanError {
    AudioPlanError::Plan(format!("keep_line: {}", message.into()))
}

fn is_line_mark(anim: &Animation) -> bool {
    LINE_NAMES.contains(&anim.name())
}

fn is_music_name(name: &str) -> bool {
    let lower = name.to_lowercase();
    ["music", "song", "track", "score"]
        .iter()
        .any(|k| lower.contains(k))
}

// ---------------------------------------------------------------- Fuzzy line matching

/// Lowercase letters and digits only (strips punctuation, apostrophes, spaces) (`matchKey`).
pub fn match_key(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric())
        .collect()
}

#[derive(Debug, Clone)]
struct FoldedToken {
    key: String,
    from: usize,
    to: usize,
}

fn folded(keys: &[String]) -> Vec<FoldedToken> {
    let mut out: Vec<FoldedToken> = Vec::new();
    let mut i = 0usize;
    while i < keys.len() {
        let mut size = 0usize;
        let max_n = 4.min(out.len());
        for n in (1..=max_n).rev() {
            if i + n <= keys.len() {
                let start_out = out.len() - n;
                if (0..n).all(|off| out[start_out + off].key == keys[i + off]) {
                    size = n;
                    break;
                }
            }
        }
        if size > 0 {
            if let Some(last) = out.last_mut() {
                last.to = i + size - 1;
            }
            i += size;
        } else {
            out.push(FoldedToken {
                key: keys[i].clone(),
                from: i,
                to: i,
            });
            i += 1;
        }
    }
    out
}

/// One matched word returned by `find_line`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MatchedLineWord {
    pub text: String,
    pub at: f64,
    pub end: f64,
}

/// Result of `find_line`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct FoundLine {
    pub words: Vec<MatchedLineWord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

/// Leniently match `line` inside `words` (`engine/keepLine.js findLine`).
///
/// Order of attempts:
/// 1. Exact key match.
/// 2. Last typed word as a prefix (>= 3 chars) of the heard word.
/// 3. Immediate 1..=4 token repeats folded on both sides.
/// 4. Spaceless / CJK concatenation of consecutive heard tokens when `line` has 1 token.
/// 5. Longest prefix of the typed line (`>= max(3, ceil(len/2))`), with a note.
pub fn find_line(words: &[CaptionWord], line: &str) -> Option<FoundLine> {
    let wanted: Vec<String> = line
        .split_whitespace()
        .map(match_key)
        .filter(|s| !s.is_empty())
        .collect();
    if wanted.is_empty() || words.is_empty() {
        return None;
    }
    let said: Vec<String> = words.iter().map(|w| match_key(&w.text)).collect();
    let span = |from: usize, to: usize| -> Vec<MatchedLineWord> {
        words[from..=to]
            .iter()
            .map(|w| MatchedLineWord {
                text: w.text.clone(),
                at: w.start,
                end: w.end,
            })
            .collect()
    };
    let same = |heard: &str, typed: &str, last: bool| -> bool {
        heard == typed || (last && typed.chars().count() >= 3 && heard.starts_with(typed))
    };
    let run_in = |keys: &[String], want: &[String], prefix: bool| -> Option<usize> {
        if want.len() > keys.len() {
            return None;
        }
        for i in 0..=(keys.len() - want.len()) {
            if want
                .iter()
                .enumerate()
                .all(|(off, k)| same(&keys[i + off], k, prefix && off + 1 == want.len()))
            {
                return Some(i);
            }
        }
        None
    };

    if let Some(at) = run_in(&said, &wanted, false).or_else(|| run_in(&said, &wanted, true)) {
        return Some(FoundLine {
            words: span(at, at + wanted.len() - 1),
            note: None,
        });
    }

    let heard_fold = folded(&said);
    let heard_fold_keys: Vec<String> = heard_fold.iter().map(|t| t.key.clone()).collect();
    let wanted_fold_keys: Vec<String> = folded(&wanted).into_iter().map(|t| t.key).collect();
    if let Some(fold_at) = run_in(&heard_fold_keys, &wanted_fold_keys, false) {
        let from = heard_fold[fold_at].from;
        let to = heard_fold[fold_at + wanted_fold_keys.len() - 1].to;
        return Some(FoundLine {
            words: span(from, to),
            note: None,
        });
    }

    if wanted.len() == 1 {
        let target_len = wanted[0].len();
        for from in 0..said.len() {
            let mut joined = String::new();
            for (to, tok) in said.iter().enumerate().skip(from) {
                if joined.len() >= target_len {
                    break;
                }
                joined.push_str(tok);
                if to > from && joined == wanted[0] {
                    return Some(FoundLine {
                        words: span(from, to),
                        note: None,
                    });
                }
            }
        }
    }

    let min_count = 3usize.max(wanted.len().div_ceil(2));
    if wanted.len() > min_count {
        for count in (min_count..wanted.len()).rev() {
            if let Some(start) = run_in(&said, &wanted[..count], false) {
                let found = span(start, start + count - 1);
                let joined_text = found
                    .iter()
                    .map(|w| w.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" ");
                return Some(FoundLine {
                    words: found,
                    note: Some(format!(
                        "kept the first {count} of {} typed words, as heard: \"{joined_text}\"",
                        wanted.len()
                    )),
                });
            }
        }
    }
    None
}

// ---------------------------------------------------------------- Kept stretches & silencing

fn is_false(value: &bool) -> bool {
    !*value
}

/// One audible stretch kept on a layer by `keep_line` (`keptRanges`).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct KeptRange {
    pub start: f64,
    pub end: f64,
    #[serde(default, skip_serializing_if = "is_false")]
    pub sound: bool,
}

/// Extract audible stretches left by earlier `keep_line` animations (`keptRanges`).
pub fn kept_ranges(layer: &Layer) -> Vec<KeptRange> {
    let mut marks: Vec<&Animation> = layer
        .animations
        .iter()
        .filter(|a| {
            matches!(
                a.name(),
                LINE_UP_NAME | SOUND_UP_NAME | LINE_DOWN_NAME | SOUND_DOWN_NAME
            )
        })
        .collect();
    marks.sort_by(|a, b| a.start().total_cmp(&b.start()));
    let mut ranges = Vec::new();
    let mut open: Option<(f64, bool)> = None;
    for mark in marks {
        if matches!(mark.name(), LINE_UP_NAME | SOUND_UP_NAME) {
            open = Some((mark.start() + anim_duration(mark), mark.name() == SOUND_UP_NAME));
        } else {
            let (start, sound) = match open.take() {
                Some((at, s)) => (at, s),
                None => (0.0, mark.name() == SOUND_DOWN_NAME),
            };
            ranges.push(KeptRange {
                start,
                end: mark.start(),
                sound,
            });
        }
    }
    if let Some((at, sound)) = open {
        ranges.push(KeptRange {
            start: at,
            end: f64::INFINITY,
            sound,
        });
    }
    ranges
}

fn merge_kept_ranges(mut ranges: Vec<KeptRange>) -> Vec<KeptRange> {
    ranges.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut out: Vec<KeptRange> = Vec::new();
    for r in ranges {
        if let Some(last) = out.last_mut() {
            if r.start - last.end < UP_PAD + DOWN_PAD + 0.05 {
                last.end = last.end.max(r.end);
                if !r.sound {
                    last.sound = false;
                }
                continue;
            }
        }
        out.push(r);
    }
    out
}

fn silence_around(ranges: &[KeptRange], volume: f64, scene_duration: f64) -> Vec<Animation> {
    let mut added = Vec::new();
    let mut push_ramp = |name: &str, start: f64, end: f64, from: f64, to: f64| {
        added.push(make_volume_anim(
            name,
            start,
            round3(end - start).max(SHORTEST),
            "smooth",
            from,
            to,
        ));
    };
    if ranges.is_empty() {
        push_ramp(LINE_MUTE_NAME, 0.0, SHORTEST, volume, 0.0);
    }
    for (idx, r) in ranges.iter().enumerate() {
        let up_start = (r.start - UP_PAD).max(0.0);
        if idx == 0 && up_start > 0.002 {
            push_ramp(LINE_MUTE_NAME, 0.0, SHORTEST, volume, 0.0);
        }
        if up_start > 0.002 {
            let name = if r.sound { SOUND_UP_NAME } else { LINE_UP_NAME };
            push_ramp(name, up_start, r.start, 0.0, volume);
        }
        if r.end.is_finite() && r.end + DOWN_PAD < scene_duration - 0.002 {
            let name = if r.sound {
                SOUND_DOWN_NAME
            } else {
                LINE_DOWN_NAME
            };
            push_ramp(name, r.end, r.end + DOWN_PAD, volume, 0.0);
        }
    }
    added
}

// ---------------------------------------------------------------- Types for keep_line op & receipt

/// Lift option for `keep_line`: `true`, `false`, or `"gain"`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum KeepLineLift {
    Flag(bool),
    Mode(String),
}

impl KeepLineLift {
    pub fn is_lifting(&self) -> bool {
        match self {
            Self::Flag(true) => true,
            Self::Mode(s) if s == "gain" => true,
            _ => false,
        }
    }

    pub fn is_gain(&self) -> bool {
        matches!(self, Self::Mode(s) if s == "gain")
    }

    pub fn label(&self) -> &'static str {
        match self {
            Self::Flag(true) => "true",
            Self::Flag(false) => "false",
            Self::Mode(s) if s == "gain" => "\"gain\"",
            Self::Mode(_) => "invalid",
        }
    }
}

/// Parameters for `keep_line`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeepLineOp {
    pub scene_id: String,
    pub layer_id: String,
    #[serde(default)]
    pub line: Option<String>,
    #[serde(default)]
    pub from: Option<f64>,
    #[serde(default)]
    pub to: Option<f64>,
    #[serde(default)]
    pub sound: Option<String>,
    #[serde(default)]
    pub text: Option<String>,
    #[serde(default)]
    pub subtitle: Option<bool>,
    #[serde(default)]
    pub look: Option<String>,
    #[serde(default)]
    pub name: Option<String>,
    #[serde(default)]
    pub duck_id: Option<String>,
    #[serde(default)]
    pub duck_none: bool,
    #[serde(default)]
    pub dip: Option<f64>,
    #[serde(default)]
    pub dropout: Option<bool>,
    #[serde(default)]
    pub wait: Option<f64>,
    #[serde(default)]
    pub lift: Option<KeepLineLift>,
    #[serde(default)]
    pub level: Option<f64>,
    #[serde(default)]
    pub even: Option<bool>,
    #[serde(default)]
    pub transcript: Option<Transcript>,
    #[serde(default)]
    pub levels: HashMap<String, LoudnessCurve>,
    #[serde(default)]
    pub beats: HashMap<String, BeatAnalysis>,
    #[serde(default)]
    pub events: Option<Vec<SoundEvent>>,
    #[serde(default)]
    pub events_why: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeepLineMixInfo {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub music: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub around: Option<f64>,
    pub under: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub change: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GainStageInfo {
    pub db: f64,
    pub line: [f64; 2],
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub noise: Option<[f64; 2]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LevelShiftInfo {
    pub db: f64,
    pub line: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub over_lu: Option<f64>,
    #[serde(default)]
    pub music_out: bool,
    pub voice_level: f64,
    #[serde(default)]
    pub kept: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub peak_cap: Option<f64>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VoiceLevelChange {
    pub before: Option<f64>,
    pub after: Option<f64>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub others: BTreeMap<String, [Option<f64>; 2]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipSoundInfo {
    pub line: f64,
    pub floor: f64,
    pub under: f64,
    pub share: i64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CutOffInfo {
    pub layer: String,
    pub stops: f64,
    pub words: String,
    pub word_end: f64,
    pub longer: f64,
    pub until: f64,
    pub note: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeepLineEvenInfo {
    pub median: f64,
    pub spread: f64,
    pub places: Vec<[f64; 3]>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeepLineSongFactor {
    pub layer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub under: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub low: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub high: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub asked: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum KeepLineSubtitleInfo {
    Added {
        name: String,
        pages: usize,
        look: String,
        at: [f64; 2],
    },
    Kept {
        name: String,
        kept: bool,
    },
    State(String),
}

impl KeepLineSubtitleInfo {
    pub fn status(&self) -> &str {
        match self {
            Self::Added { .. } => "added",
            Self::Kept { .. } => "kept",
            Self::State(s) => s.as_str(),
        }
    }
}

fn serialize_duck_opt<S>(
    value: &Option<KeepLineDuckInfo>,
    serializer: S,
) -> Result<S::Ok, S::Error>
where
    S: serde::Serializer,
{
    match value {
        Some(info) => info.serialize(serializer),
        None => serializer.serialize_str("none"),
    }
}

fn deserialize_duck_opt<'de, D>(deserializer: D) -> Result<Option<KeepLineDuckInfo>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    let val = serde_json::Value::deserialize(deserializer)?;
    match val {
        serde_json::Value::Null => Ok(None),
        serde_json::Value::String(ref s) if s == "none" => Ok(None),
        other => serde_json::from_value(other)
            .map(Some)
            .map_err(serde::de::Error::custom),
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeepLineDuckInfo {
    pub layer: String,
    pub to: f64,
    pub summary: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeepLineSoundInfo {
    pub label: String,
    pub sure: f64,
    pub db: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SharedBedInfo {
    pub at: [f64; 2],
    pub bed: f64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DropReturnInfo {
    pub at: f64,
    pub cue: String,
    pub before: f64,
    pub after: f64,
    pub rise: f64,
}

/// Hidden link state stored on `KeepLineReceipt` so `lower_kept_line` can update ways & notes.
#[derive(Debug, Clone, PartialEq)]
pub struct KeepLineLevelsLink {
    pub ways: LineWaysResult,
    pub level: f64,
    pub way: String,
    pub note: Option<usize>,
}

/// Complete receipt returned by `apply_keep_line`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeepLineReceipt {
    pub layer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
    pub scene: [f64; 2],
    pub file: [f64; 2],
    pub volume: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heard: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sound: Option<KeepLineSoundInfo>,
    pub kept: usize,
    pub subtitle: KeepLineSubtitleInfo,
    #[serde(
        default,
        serialize_with = "serialize_duck_opt",
        deserialize_with = "deserialize_duck_opt"
    )]
    pub duck: Option<KeepLineDuckInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mix: Option<KeepLineMixInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gain: Option<GainStageInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub level: Option<LevelShiftInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice_level: Option<VoiceLevelChange>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub clip_sound: Option<ClipSoundInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut: Option<CutOffInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ways: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub way: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bed: Option<SharedBedInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dips: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub drop: Option<DropReturnInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub even: Option<KeepLineEvenInfo>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub song: Option<KeepLineSongFactor>,
    pub summary: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub notes: Vec<String>,
    #[serde(skip)]
    pub levels_link: Option<KeepLineLevelsLink>,
}

// ---------------------------------------------------------------- Helper internals

#[derive(Debug, Clone)]
struct WordWithProb {
    text: String,
    start: f64,
    end: f64,
    p: f64,
}

fn heard_lines_summary(words: &[WordWithProb]) -> String {
    let mut lines: Vec<Vec<&WordWithProb>> = Vec::new();
    let mut current: Vec<&WordWithProb> = Vec::new();
    for (idx, w) in words.iter().enumerate() {
        current.push(w);
        let next = words.get(idx + 1);
        let ends = w
            .text
            .trim_end_matches(['"', '\'', ')', ']'])
            .chars()
            .last()
            .is_some_and(|c| matches!(c, '.' | '!' | '?' | '\u{2026}'));
        if next.is_none() || ends || next.is_some_and(|n| n.start - w.end >= 0.6) {
            lines.push(std::mem::take(&mut current));
        }
    }
    let shown: Vec<String> = lines
        .iter()
        .take(4)
        .map(|l| {
            let text = l
                .iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>()
                .join(" ")
                .replace('"', "'");
            format!(
                "\"{text}\" {}-{} s",
                round1(l[0].start),
                round1(l.last().unwrap().end)
            )
        })
        .collect();
    if lines.len() > 4 {
        format!("{} +{} more", shown.join(" · "), lines.len() - 4)
    } else {
        shown.join(" · ")
    }
}

fn sound_matches(label: &str, key: &str) -> bool {
    if match_key(label) == key {
        return true;
    }
    label
        .split(|c: char| c == '_' || c.is_whitespace())
        .any(|w| match_key(w).starts_with(key))
}

fn line_cut_off(
    plays: &[(String, String, MediaPlaybackRange)],
    start: f64,
    end: f64,
    words: Option<&[TranscriptWord]>,
) -> Option<CutOffInfo> {
    let words = words?;
    if words.is_empty() {
        return None;
    }
    let (_, piece_name, play) = plays
        .iter()
        .find(|(_, _, p)| p.start < end - 0.001 && end >= p.end - 0.05)?;
    if play.remapped {
        return None;
    }
    let file_end = play.offset + play.duration;
    let file_start = play.offset + (start - play.start).max(0.0);
    let mut sorted: Vec<&TranscriptWord> = words
        .iter()
        .filter(|w| w.start.is_finite() && w.end.is_finite())
        .collect();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut run: Vec<&TranscriptWord> = Vec::new();
    let mut reach = file_end;
    for &w in &sorted {
        if w.end <= file_end + 0.02 {
            continue;
        }
        if w.start > reach + RUN_GAP {
            break;
        }
        run.push(w);
        reach = reach.max(w.end);
    }
    if run.is_empty() || run[0].start < file_start - 0.02 {
        return None;
    }
    let spoken_to_stop = sorted.iter().any(|w| {
        w.start >= file_start - 0.02 && w.end <= file_end + 0.02 && w.end >= file_end - RUN_GAP
    });
    if run[0].start >= file_end && !spoken_to_stop {
        return None;
    }
    let word_end = round3(play.end + (reach - file_end));
    let words_text = run
        .iter()
        .map(|w| w.text.trim())
        .collect::<Vec<_>>()
        .join(" ");
    let longer = round3(reach - file_end + DOWN_PAD);
    let until = round3(word_end + DOWN_PAD);
    let preview: String = words_text.chars().take(60).collect();
    Some(CutOffInfo {
        layer: piece_name.clone(),
        stops: round3(play.end),
        words: words_text,
        word_end,
        longer,
        until,
        note: format!(
            "the line runs on past where {piece_name} stops at {} s: \"{preview}\" ends at {word_end} s; {piece_name} playing {longer} s longer (to {until} s, its Hide, duration or trim moved there) keeps the whole line",
            round3(play.end)
        ),
    })
}

fn shown_stretches_chain(chain: &[&Layer], duration: f64) -> Vec<(f64, f64)> {
    if chain.iter().any(|l| !l.visible) {
        return Vec::new();
    }
    let mut hidden: Vec<(f64, f64)> = chain
        .iter()
        .flat_map(|l| hidden_ranges(&l.animations, duration))
        .collect();
    hidden.sort_by(|a, b| a.0.total_cmp(&b.0));
    let mut shown = Vec::new();
    let mut at = 0.0_f64;
    for (s, e) in hidden {
        if s > at {
            shown.push((at, s));
        }
        at = at.max(e);
    }
    if at < duration {
        shown.push((at, duration));
    }
    shown
}

struct CaptionGroupSummary {
    name: String,
    is_root_group: bool,
    starts: Vec<f64>,
    over: Vec<(String, String)>,
    own: bool,
}

fn caption_groups(scene: &Scene, start: f64, end: f64) -> Vec<CaptionGroupSummary> {
    let by_id: HashMap<&str, &Layer> = scene.layers.iter().map(|l| (l.id.as_str(), l)).collect();
    let mut groups: BTreeMap<String, CaptionGroupSummary> = BTreeMap::new();
    for text in scene
        .layers
        .iter()
        .filter(|l| l.layer_type == LayerType::Text && l.role == Some(LayerRole::Caption))
    {
        let mut chain: Vec<&Layer> = Vec::new();
        let mut seen: HashSet<&str> = HashSet::new();
        let mut cur: Option<&Layer> = Some(text);
        while let Some(item) = cur {
            if !seen.insert(item.id.as_str()) {
                break;
            }
            chain.push(item);
            cur = item.parent_id.as_deref().and_then(|pid| by_id.get(pid).copied());
        }
        let root = *chain.last().unwrap();
        let entry = groups.entry(root.id.clone()).or_insert_with(|| CaptionGroupSummary {
            name: root.name.clone(),
            is_root_group: root.layer_type == LayerType::Group && root.parent_id.is_none(),
            starts: Vec::new(),
            over: Vec::new(),
            own: false,
        });
        let shown = shown_stretches_chain(&chain, scene.duration);
        entry.starts.extend(shown.iter().map(|(s, _)| *s));
        if shown.iter().any(|&(s, e)| s < end - 0.01 && e > start + 0.01) {
            let clean_text = text.text.split_whitespace().collect::<Vec<_>>().join(" ");
            entry.over.push((text.name.clone(), clean_text));
        }
    }
    groups
        .into_values()
        .map(|mut g| {
            g.own = !g.starts.is_empty()
                && g.starts.iter().all(|&t| t >= start - 0.05 && t <= end);
            g
        })
        .collect()
}

fn words_of_text(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(match_key)
        .filter(|w| !w.is_empty())
        .collect()
}

struct SubOver {
    name: String,
    text: String,
    change: String,
}

fn subtitles_over(groups: &[CaptionGroupSummary], said: &[WordWithProb]) -> Vec<SubOver> {
    let heard: HashSet<String> = said.iter().flat_map(|w| words_of_text(&w.text)).collect();
    groups
        .iter()
        .filter(|g| !g.over.is_empty())
        .filter(|g| {
            if g.own {
                return true;
            }
            let shared: HashSet<String> = g
                .over
                .iter()
                .flat_map(|(_, t)| words_of_text(t))
                .filter(|w| heard.contains(w))
                .collect();
            !heard.is_empty() && shared.len() >= heard.len().div_ceil(2)
        })
        .map(|g| {
            let joined = g
                .over
                .iter()
                .map(|(_, t)| t.as_str())
                .collect::<Vec<_>>()
                .join(" ");
            let change = if g.own && g.is_root_group {
                format!("text:\"<the words said>\" with name:\"{}\" replaces it", g.name)
            } else {
                format!(
                    "update_layer {{layer:\"{}\", properties:{{text:\"<the words said>\"}}}} changes its words{}",
                    g.over[0].0,
                    if g.own {
                        String::new()
                    } else {
                        format!(", the rest of {} stays", g.name)
                    }
                )
            };
            SubOver {
                name: g.name.clone(),
                text: joined,
                change,
            }
        })
        .collect()
}

fn song_piece_ids(scene: &Scene, music_id: &str) -> Vec<String> {
    let head = scene
        .layers
        .iter()
        .find(|l| l.id == music_id)
        .and_then(fit_music_head)
        .unwrap_or(music_id)
        .to_string();
    scene
        .layers
        .iter()
        .filter(|l| l.id == head || fit_music_head(l) == Some(head.as_str()))
        .filter(|l| media_playback_range(l, scene.duration).is_some())
        .map(|l| l.id.clone())
        .collect()
}

#[derive(Debug, Clone)]
struct DuckPair {
    down_idx: Option<usize>,
    up_idx: Option<usize>,
    start: f64,
    end: f64,
    level: f64,
    from_vol: Option<f64>,
}

fn duck_pairs(layer: &Layer) -> Vec<DuckPair> {
    let mut marks: Vec<(usize, &Animation)> = layer
        .animations
        .iter()
        .enumerate()
        .filter(|(_, a)| matches!(a.name(), DUCK_NAME_DOWN | DUCK_NAME_UP))
        .collect();
    marks.sort_by(|a, b| a.1.start().total_cmp(&b.1.start()));
    let mut pairs = Vec::new();
    let mut open: Option<(usize, f64, Option<f64>, Option<f64>)> = None;
    for (idx, mark) in marks {
        if mark.name() == DUCK_NAME_DOWN {
            if let Some((d_idx, d_start, d_to, d_from)) = open {
                pairs.push(DuckPair {
                    down_idx: Some(d_idx),
                    up_idx: None,
                    start: d_start,
                    end: mark.start(),
                    level: d_to.unwrap_or(1.0),
                    from_vol: d_from,
                });
            }
            open = Some((idx, mark.start(), anim_to_volume(mark), anim_from_volume(mark)));
        } else {
            let end = mark.start() + anim_duration(mark);
            let u_from = anim_from_volume(mark);
            match open.take() {
                Some((d_idx, d_start, d_to, d_from)) => pairs.push(DuckPair {
                    down_idx: Some(d_idx),
                    up_idx: Some(idx),
                    start: d_start,
                    end,
                    level: d_to.or(u_from).unwrap_or(1.0),
                    from_vol: d_from,
                }),
                None => pairs.push(DuckPair {
                    down_idx: None,
                    up_idx: Some(idx),
                    start: 0.0,
                    end,
                    level: u_from.unwrap_or(1.0),
                    from_vol: None,
                }),
            }
        }
    }
    if let Some((d_idx, d_start, d_to, d_from)) = open {
        pairs.push(DuckPair {
            down_idx: Some(d_idx),
            up_idx: None,
            start: d_start,
            end: f64::INFINITY,
            level: d_to.unwrap_or(1.0),
            from_vol: d_from,
        });
    }
    pairs
}

fn dip_chain_text(scene: &Scene, music_id: &str, start: f64, end: f64) -> Option<String> {
    let pieces = song_piece_ids(scene, music_id);
    let head = pieces
        .first()
        .and_then(|id| scene.layers.iter().find(|l| l.id == *id))?;
    let music_name = scene
        .layers
        .iter()
        .find(|l| l.id == music_id)
        .map_or(head.name.as_str(), |l| l.name.as_str());
    let pairs = duck_pairs(head);
    let at = pairs.iter().position(|p| p.start < end && p.end > start)?;
    let mut first = at;
    let mut last = at;
    while first > 0
        && pairs[first - 1].up_idx.is_none()
        && (pairs[first - 1].end - pairs[first].start).abs() < 0.01
    {
        first -= 1;
    }
    while last + 1 < pairs.len()
        && pairs[last].up_idx.is_none()
        && (pairs[last].end - pairs[last + 1].start).abs() < 0.01
    {
        last += 1;
    }
    if last == first {
        return None;
    }
    let list = pairs[first..=last]
        .iter()
        .map(|p| {
            format!(
                "{} at {}-{} s",
                round3(p.level),
                round3(p.start),
                round3(p.end.min(scene.duration))
            )
        })
        .collect::<Vec<_>>()
        .join(" · ");
    Some(format!("{music_name} under the lines: {list}"))
}

fn mix_over(
    curve: Option<&LoudnessCurve>,
    scene: &Scene,
    piece_ids: &[String],
    line: Option<(f64, f64, f64)>,
    from: f64,
    to: f64,
) -> Option<f64> {
    let curve = curve?;
    let pieces: Vec<(&Layer, MediaPlaybackRange)> = piece_ids
        .iter()
        .filter_map(|id| scene.layers.iter().find(|l| l.id == *id))
        .filter_map(|l| media_playback_range(l, scene.duration).map(|r| (l, r)))
        .collect();
    let mut totals = Vec::new();
    let mut time = from;
    while time < to - 1e-9 {
        let mut energy = 0.0_f64;
        for &(layer, range) in &pieces {
            if let Some(val) = heard_loudness(curve, layer, range, time, time + 0.1, 1.0) {
                energy += 10f64.powf(val / 10.0);
            }
        }
        if let Some((ls, le, lh)) = line {
            if lh.is_finite() && time + 0.05 >= ls && time + 0.05 < le {
                energy += 10f64.powf(lh / 10.0);
            }
        }
        if energy > 0.0 {
            totals.push(10.0 * energy.log10());
        }
        time += 0.1;
    }
    energy_mean(&totals).map(round1)
}

#[derive(Debug, Clone)]
struct SceneKeptLine {
    start: f64,
    end: f64,
    layer_id: String,
    layer_name: String,
}

fn scene_kept_lines(scene: &Scene, song_ids: &HashSet<String>) -> Vec<SceneKeptLine> {
    scene
        .layers
        .iter()
        .filter(|l| !song_ids.contains(&l.id) && l.animations.iter().any(is_line_mark))
        .flat_map(|l| {
            kept_ranges(l)
                .into_iter()
                .filter(|r| r.end.is_finite())
                .map(|r| SceneKeptLine {
                    start: r.start,
                    end: r.end,
                    layer_id: l.id.clone(),
                    layer_name: l.name.clone(),
                })
        })
        .collect()
}

fn return_time(
    scene: &Scene,
    music: &Layer,
    analysis: Option<&BeatAnalysis>,
    end: f64,
    dropout: bool,
    wait: Option<f64>,
    sections: &[&Cue],
) -> Option<(f64, &'static str, Option<String>, Option<f64>)> {
    let range = media_playback_range(music, scene.duration)?;
    if range.remapped {
        return None;
    }
    let open = |t: f64| t < scene.duration.min(range.end) - 0.01;
    let has_beats = analysis.is_some_and(|a| !a.beats.is_empty());
    let mut spacing: Vec<f64> = if let Some(a) = analysis {
        a.beats
            .windows(2)
            .map(|w| w[1] - w[0])
            .filter(|&g| g > 0.0)
            .collect()
    } else {
        Vec::new()
    };
    spacing.sort_by(|a, b| a.total_cmp(b));
    let limit = match wait {
        Some(w) if w.is_finite() => w,
        _ if !spacing.is_empty() => 2.0 * spacing[spacing.len() / 2],
        _ => SECTION_REACH,
    };
    if dropout {
        if let Some(cue) = sections
            .iter()
            .find(|c| c.time >= end - 0.001 && c.time - end <= limit + 1e-6 && open(c.time))
        {
            return Some((round3(cue.time), "section", Some(cue.name.clone()), None));
        }
    }
    let analysis = analysis?;
    if !has_beats {
        return None;
    }
    let in_scene = |t: f64| range.start + (t - range.offset);
    let earliest = end + if dropout { DOWN_PAD } else { MIN_RELEASE };
    let next_beat = analysis
        .beats
        .iter()
        .map(|&t| in_scene(t))
        .find(|&t| t >= earliest);
    if !dropout {
        return next_beat.filter(|&t| open(t)).map(|t| (round3(t), "beat", None, None));
    }
    let down = bar_lines(analysis, &[])
        .and_then(|bl| bl.lines.into_iter().map(in_scene).find(|&t| t >= earliest));
    let down_ok = down.is_some_and(open);
    if down_ok && down.unwrap() - end <= limit + 1e-6 {
        return Some((round3(down.unwrap()), "downbeat", None, None));
    }
    if let Some(nb) = next_beat.filter(|&t| open(t)) {
        return Some((round3(nb), "beat", None, down_ok.then(|| round3(down.unwrap()))));
    }
    if down_ok {
        return Some((round3(down.unwrap()), "downbeat", None, None));
    }
    None
}

fn hit_back(scene: &mut Scene, music_id: &str, end: f64, at: f64) {
    let head = scene
        .layers
        .iter()
        .find(|l| l.id == music_id)
        .and_then(fit_music_head)
        .unwrap_or(music_id)
        .to_string();
    for layer in &mut scene.layers {
        if layer.id != head && fit_music_head(layer) != Some(head.as_str()) {
            continue;
        }
        for anim in &mut layer.animations {
            if anim.name() == DUCK_NAME_UP
                && anim.start() + anim_duration(anim) >= end - 0.01
                && anim.start() < at
            {
                if let Animation::Custom(t) = anim {
                    t.start = round3(t.start.max(at - HIT_IN));
                    t.duration = round3(at - t.start).max(SHORTEST);
                }
            }
        }
    }
}

fn sound_room(line: f64, under: f64) -> f64 {
    if !line.is_finite() || !under.is_finite() {
        return 0.0;
    }
    round1((line - LINE_OVER_BED - under).clamp(-20.0, 0.0))
}

fn gain_words(stage: &GainStageInfo) -> String {
    let factor = round2(10f64.powf(stage.db / 20.0));
    let noise_str = stage
        .noise
        .map(|[a, b]| format!(", the noise under it {a} -> {b} LUFS"))
        .unwrap_or_default();
    format!(
        "a +{} dB gain stage on this line only (x{factor}): the line {} -> {} LUFS{noise_str}",
        stage.db, stage.line[0], stage.line[1]
    )
}

fn bed_wording(notes: &mut [String], bed: f64) {
    for note in notes.iter_mut() {
        *note = note.replace(
            "; music out under the line",
            &format!("; the music at its bed ({bed}) under the line"),
        );
        if let Some(pos) = note.find(", so the music goes out under it") {
            let after = &note[pos + ", so the music goes out under it".len()..];
            if after.is_empty() || after.starts_with(';') {
                *note = format!(
                    "{}, so a dip cannot hold it: the music sits at a bed of {bed} under it, shared with another line's dip{after}",
                    &note[..pos]
                );
            }
        }
    }
}

fn set_anim_volume(anim: &mut Animation, is_to: bool, val: f64) {
    if let Animation::Custom(t) | Animation::In(t) | Animation::Out(t) = anim {
        if is_to {
            t.to.insert("volume".to_string(), json!(val));
        } else {
            t.from.insert("volume".to_string(), json!(val));
        }
    }
}

fn share_bed(
    scene: &mut Scene,
    music_id: &str,
    levels: &HashMap<String, LoudnessCurve>,
    start: f64,
    end: f64,
    own_ids: &HashSet<String>,
    silent: bool,
    given: bool,
) -> Option<(Option<(f64, f64)>, Option<f64>, String)> {
    let piece_ids = song_piece_ids(scene, music_id);
    let head_id = piece_ids.first()?.clone();
    let song_set: HashSet<String> = piece_ids.iter().cloned().collect();
    let head_layer = scene.layers.iter().find(|l| l.id == head_id)?;
    let head_range = media_playback_range(head_layer, scene.duration)?;
    let pair = duck_pairs(head_layer)
        .into_iter()
        .find(|p| p.start < end && p.end > start && (p.level <= 0.001 || !silent))?;

    let mut lines: Vec<SceneKeptLine> = scene_kept_lines(scene, &song_set)
        .into_iter()
        .filter(|l| l.start < pair.end && l.end > pair.start)
        .collect();
    lines.sort_by(|a, b| a.start.total_cmp(&b.start));
    let has_others = lines
        .iter()
        .any(|l| !(own_ids.contains(&l.layer_id) && l.start < end + 0.01 && l.end > start - 0.01));
    if !has_others {
        return None;
    }

    let mut gap: Option<(f64, f64)> = None;
    for i in 1..lines.len() {
        let from = lines[..i]
            .iter()
            .map(|l| l.end)
            .fold(f64::NEG_INFINITY, f64::max);
        let len = lines[i].start - from;
        if len > gap.map_or(0.0, |(gs, ge)| ge - gs) {
            gap = Some((round3(from), round3(lines[i].start)));
        }
    }

    let bare = without_dips(head_layer);
    let left = pair
        .from_vol
        .unwrap_or_else(|| volume_at(&bare, pair.start));
    let spans = format!(
        "{} s",
        lines
            .iter()
            .map(|l| format!("{}-{}", round1(l.start), round1(l.end)))
            .collect::<Vec<_>>()
            .join(", ")
    );

    if silent {
        let gap_msg = gap
            .map(|(gs, ge)| {
                format!(
                    ": no music in the {} s between them at {gs}-{ge} s",
                    round1(ge - gs)
                )
            })
            .unwrap_or_default();
        return Some((
            gap,
            None,
            format!(
                "the lines at {spans} share one dip with the music out (dip:0){gap_msg}; without dip:0 the music holds a measured bed there"
            ),
        ));
    }

    if given {
        let level_r = round3(pair.level);
        let gap_msg = gap
            .map(|(gs, ge)| {
                format!(
                    ", through the {} s between them at {gs}-{ge} s",
                    round1(ge - gs)
                )
            })
            .unwrap_or_default();
        return Some((
            gap,
            Some(level_r),
            format!(
                "the lines at {spans} share one dip at the dip given, {level_r}{gap_msg}; without dip the music holds a measured bed there"
            ),
        ));
    }

    let heard: Vec<Option<f64>> = lines
        .iter()
        .map(|l| {
            let layer = scene.layers.iter().find(|x| x.id == l.layer_id)?;
            let vl = layer.voice_level?;
            if !vl.is_finite() {
                return None;
            }
            let raw = levels.get(&layer.id).and_then(|c| {
                loudness_over(
                    c,
                    &[TimeSpan {
                        start: media_sound_time(layer, l.start),
                        end: media_sound_time(layer, l.end),
                    }],
                )
            });
            let capped = raw.map_or(vl, |r| vl.min(r + lift_cap(layer)));
            Some(capped + db_from_volume(layer.volume))
        })
        .collect();
    let music_lvl = levels.get(music_id).and_then(|c| {
        heard_loudness(
            c,
            &bare,
            head_range,
            pair.start.max(lines[0].start),
            pair.end.min(lines.last().unwrap().end),
            1.0,
        )
    });
    let measured = heard.iter().all(Option::is_some) && music_lvl.is_some();
    let quietest_raw = heard
        .iter()
        .flatten()
        .copied()
        .fold(f64::INFINITY, f64::min);
    let needed = if measured {
        Some(quietest_raw - LINE_OVER_BED - music_lvl.unwrap())
    } else {
        None
    };
    let bed_db = match needed {
        Some(n) => n.clamp(BED_LOWEST, 0.0),
        None => db_from_volume(DIP_FLOOR),
    };

    for pid in &piece_ids {
        if let Some(layer) = scene.layers.iter_mut().find(|l| l.id == *pid) {
            let pairs_p = duck_pairs(layer);
            if let Some(m) = pairs_p
                .iter()
                .find(|p| (p.start - pair.start).abs() < 0.002 && (p.level - pair.level).abs() <= 0.001)
            {
                let from = m
                    .from_vol
                    .unwrap_or_else(|| volume_at(&without_dips(layer), m.start));
                let b = round3(from * 10f64.powf(bed_db / 20.0));
                if let Some(di) = m.down_idx {
                    set_anim_volume(&mut layer.animations[di], true, b);
                }
                if let Some(ui) = m.up_idx {
                    set_anim_volume(&mut layer.animations[ui], false, b);
                }
            }
        }
    }

    let bed = round3(left * 10f64.powf(bed_db / 20.0));
    let gap_level = gap.and_then(|(gs, ge)| mix_over(levels.get(music_id), scene, &piece_ids, None, gs, ge));
    let quietest = round1(quietest_raw);
    let how = if !measured {
        "not measured: a starting guess at the -20 dB floor".to_string()
    } else if needed.unwrap() < BED_LOWEST {
        format!(
            "held at {BED_LOWEST} dB, a starting guess for the lowest bed still heard: the quietest line, {quietest} LUFS, is {} LU over it",
            round1(quietest - music_lvl.unwrap() - bed_db)
        )
    } else {
        format!("{LINE_OVER_BED} LU under the quietest line, {quietest} LUFS, measured")
    };
    let gap_part = gap
        .map(|(gs, ge)| {
            format!(
                ", {} in the {} s between them at {gs}-{ge} s",
                gap_level.map_or_else(|| "unmeasured".to_string(), |g| format!("{g} LUFS measured")),
                round1(ge - gs)
            )
        })
        .unwrap_or_default();
    let note = format!(
        "the lines at {spans} share one dip: the music holds a bed at {bed} ({} dB; {how}) through it instead of going out{gap_part}; dropout:true with dip:0 keeps the music out there",
        round1(bed_db)
    );
    Some((gap, Some(bed), note))
}

fn other_sound_in(
    scene: &Scene,
    song_set: &HashSet<String>,
    own_ids: &HashSet<String>,
    pair: &DuckPair,
    levels: &HashMap<String, LoudnessCurve>,
) -> Option<String> {
    for item in &scene.layers {
        if !matches!(item.layer_type, LayerType::Audio | LayerType::Video)
            || song_set.contains(&item.id)
            || own_ids.contains(&item.id)
        {
            continue;
        }
        let ranges = audible_ranges(&scene.layers, item, scene.duration);
        for span in ranges {
            let from = span.start.max(pair.start);
            let to = span.end.min(pair.end).min(scene.duration);
            let mut heard = 0.0_f64;
            let mut t = from;
            while t < to {
                if volume_at(item, t) > 0.01 {
                    heard += 0.05;
                }
                t += 0.05;
            }
            if heard < RAMP_MIN - 1e-6 {
                continue;
            }
            let loud = match levels.get(&item.id) {
                Some(curve) => media_playback_range(item, scene.duration)
                    .and_then(|r| heard_loudness(curve, item, r, from, to, 1.0)),
                None => Some(f64::INFINITY),
            };
            if loud.is_some_and(|v| v > LOUD_LUFS) {
                return Some(item.name.clone());
            }
        }
    }
    None
}

fn remove_dips(
    scene: &mut Scene,
    music_id: &str,
    start: f64,
    end: f64,
    own_ids: &HashSet<String>,
    levels: &HashMap<String, LoudnessCurve>,
) -> (Vec<[f64; 2]>, Vec<([f64; 2], String)>) {
    let piece_ids = song_piece_ids(scene, music_id);
    let song_set: HashSet<String> = piece_ids.iter().cloned().collect();
    let others: Vec<SceneKeptLine> = scene_kept_lines(scene, &song_set)
        .into_iter()
        .filter(|l| !(own_ids.contains(&l.layer_id) && l.start < end + 0.01 && l.end > start - 0.01))
        .collect();

    let mut removed = Vec::new();
    let mut stays = Vec::new();
    let scene_dur = scene.duration;

    for (idx, pid) in piece_ids.iter().enumerate() {
        let pairs: Vec<DuckPair> = {
            let layer = scene.layers.iter().find(|l| l.id == *pid).unwrap();
            duck_pairs(layer)
                .into_iter()
                .filter(|p| {
                    p.start < end
                        && p.end > start
                        && !others.iter().any(|l| l.start < p.end && l.end > p.start)
                })
                .collect()
        };
        let mut drop_indices: HashSet<usize> = HashSet::new();
        for p in &pairs {
            if let Some(name) = other_sound_in(scene, &song_set, own_ids, p, levels) {
                if idx == 0 {
                    stays.push(([round3(p.start), round3(p.end.min(scene_dur))], name));
                }
            } else {
                if let Some(di) = p.down_idx {
                    drop_indices.insert(di);
                }
                if let Some(ui) = p.up_idx {
                    drop_indices.insert(ui);
                }
                if idx == 0 {
                    removed.push([round3(p.start), round3(p.end.min(scene_dur))]);
                }
            }
        }
        if drop_indices.is_empty() {
            continue;
        }
        let layer = scene.layers.iter_mut().find(|l| l.id == *pid).unwrap();
        let kept_anims: Vec<Animation> = layer
            .animations
            .iter()
            .enumerate()
            .filter(|(i, _)| !drop_indices.contains(i))
            .map(|(_, a)| a.clone())
            .collect();
        let mut base = layer.clone();
        base.animations = kept_anims
            .iter()
            .filter(|a| a.name() != FIT_NAME_IN && a.name() != FIT_NAME_OUT)
            .cloned()
            .collect();
        layer.animations = kept_anims
            .into_iter()
            .map(|mut a| {
                if a.name() == FIT_NAME_IN {
                    let v = round3(volume_at(&base, a.start() + anim_duration(&a)));
                    set_anim_volume(&mut a, true, v);
                } else if a.name() == FIT_NAME_OUT {
                    let v = round3(volume_at(&base, a.start()));
                    set_anim_volume(&mut a, false, v);
                }
                a
            })
            .collect();
    }
    (removed, stays)
}

fn line_over_music_at(
    scene: &Scene,
    owner: &Layer,
    owner_volume: f64,
    music: &Layer,
    start: f64,
    end: f64,
    levels: &HashMap<String, LoudnessCurve>,
    dropout: bool,
) -> Option<(LineOverMusicResult, LineOverMusicInput)> {
    let line_curve = levels.get(&owner.id)?;
    let music_curve = levels.get(&music.id)?;
    let range = media_playback_range(music, scene.duration)?;
    let raw = loudness_over(
        line_curve,
        &[TimeSpan {
            start: media_sound_time(owner, start),
            end: media_sound_time(owner, end),
        }],
    )?;
    let base = without_dips(music);
    let mut sides = Vec::new();
    if let Some(l) = heard_loudness(music_curve, &base, range, start - AROUND, start, 1.0) {
        sides.push(l);
    }
    if let Some(r) = heard_loudness(music_curve, &base, range, end, end + AROUND, 1.0) {
        sides.push(r);
    }
    let around = energy_mean(&sides).map(round1);
    let under = heard_loudness(music_curve, &base, range, start, end, 1.0).map(round1)?;
    let ceiling = loudest_heard(music_curve, &base, range);
    let measured = LineOverMusicInput {
        line: round1(raw + db_from_volume(owner_volume)),
        around,
        under,
        ceiling,
    };
    let over = line_over_music(measured, None, dropout)?;
    Some((over, measured))
}

fn song_under_factor(
    scene: &Scene,
    music_id: &str,
    owner_id: &str,
    start: f64,
    end: f64,
    asked: Option<f64>,
) -> Option<KeepLineSongFactor> {
    let music = scene.layers.iter().find(|l| l.id == music_id)?;
    let inner = 0.1_f64.min((end - start) / 4.0);
    let mut samples = Vec::new();
    let mut t = start + inner;
    while t <= end - inner + 1e-9 {
        samples.push(round3(volume_at(music, t)));
        t += 0.05;
    }
    if samples.is_empty() {
        samples.push(round3(volume_at(music, (start + end) / 2.0)));
    }
    let low = samples.iter().copied().fold(f64::INFINITY, f64::min);
    let high = samples.iter().copied().fold(f64::NEG_INFINITY, f64::max);
    let mut factor = if high - low <= 0.002 {
        KeepLineSongFactor {
            layer: music.name.clone(),
            under: Some(low),
            low: None,
            high: None,
            asked,
            note: None,
        }
    } else {
        KeepLineSongFactor {
            layer: music.name.clone(),
            under: None,
            low: Some(low),
            high: Some(high),
            asked,
            note: None,
        }
    };
    if let Some(asked_v) = asked {
        if (low - asked_v).abs() > 0.002 || (high - asked_v).abs() > 0.002 {
            let pair = duck_pairs(music)
                .into_iter()
                .find(|p| p.start < end && p.end > start && (p.level - asked_v).abs() > 0.002);
            let range_str = if (high - low).abs() > 1e-12 {
                format!("{low}-{high}")
            } else {
                format!("{low}")
            };
            if let Some(p) = pair {
                let mut song_set = HashSet::new();
                song_set.insert(music.id.clone());
                let mut names: Vec<String> = Vec::new();
                for l in scene_kept_lines(scene, &song_set) {
                    if l.layer_id != owner_id && l.start < p.end && l.end > p.start && !names.contains(&l.layer_name) {
                        names.push(l.layer_name);
                    }
                }
                if !names.is_empty() {
                    factor.note = Some(format!(
                        "{} plays x{range_str} under this line, not the dip {asked_v} asked: the dip at {}-{} s (x{}) holds {} too; keep_line {} with dip:{asked_v} sets that dip to it",
                        music.name,
                        round3(p.start),
                        round3(p.end.min(scene.duration)),
                        round3(p.level),
                        names.join(", "),
                        names[0]
                    ));
                } else {
                    factor.note = Some(format!(
                        "{} plays x{range_str} under this line, not the dip {asked_v} asked: a fade or another dip on {} covers it (inspect {} lists them)",
                        music.name, music.name, music.name
                    ));
                }
            } else {
                factor.note = Some(format!(
                    "{} plays x{range_str} under this line, not the dip {asked_v} asked: a fade or another dip on {} covers it (inspect {} lists them)",
                    music.name, music.name, music.name
                ));
            }
        }
    }
    Some(factor)
}

// ---------------------------------------------------------------- apply_keep_line

/// Apply `keep_line` to `document` in place (`engine/keepLine.js applyKeepLine`).
pub fn apply_keep_line(
    document: &mut Document,
    op: &KeepLineOp,
    measurer: &dyn TextMeasurer,
) -> Result<KeepLineReceipt, AudioPlanError> {
    let scene_idx = document
        .scenes
        .iter()
        .position(|s| s.id == op.scene_id)
        .ok_or_else(|| AudioPlanError::Plan(format!("Scene {} was not found.", op.scene_id)))?;

    // Snapshot voice_level before call
    let levels_before: HashMap<String, Option<f64>> = document.scenes[scene_idx]
        .layers
        .iter()
        .map(|l| (l.id.clone(), l.voice_level.filter(|v| v.is_finite())))
        .collect();

    // Step 1: validate op
    let (layer_name, by_sound, plays_meta, range_start, range_end) = {
        let scene = &document.scenes[scene_idx];
        let layer = scene
            .layers
            .iter()
            .find(|l| l.id == op.layer_id)
            .ok_or_else(|| fail(format!("layer {} was not found.", op.layer_id)))?;
        if !matches!(layer.layer_type, LayerType::Audio | LayerType::Video) || layer.src.is_empty() {
            return Err(fail(format!(
                "\"{}\" is a {} layer; give the audio or video layer that plays the clip.",
                layer.name,
                layer.layer_type.as_str()
            )));
        }
        let timed = op.from.is_some() || op.to.is_some();
        let by_sound = op.sound.is_some();
        if by_sound && (op.line.is_some() || timed) {
            return Err(fail(
                "give one of sound (a sound the clip readout lists), line, or from and to.",
            ));
        }
        if op.line.is_some() && timed {
            return Err(fail(
                "give line (words said in the clip) or from and to (scene seconds), not both.",
            ));
        }
        if op.line.is_none() && !timed && !by_sound {
            return Err(fail(
                "give line (words said in the clip) or from and to (scene seconds).",
            ));
        }
        if let Some(ref line) = op.line {
            if line.trim().is_empty() {
                return Err(fail("line is the words to keep, as said."));
            }
        }
        if let Some(lvl) = op.level {
            if !lvl.is_finite() || lvl.abs() > 24.0 {
                return Err(fail(
                    "level is dB to add to this line's level, a number from -24 to 24 (level:3 is 3 dB louder).",
                ));
            }
        }
        if let Some(ref t) = op.text {
            if t.trim().is_empty() {
                return Err(fail("text is the subtitle's words, a string."));
            }
        }
        if let Some(d) = op.dip {
            if !d.is_finite() || !(0.0..=1.0).contains(&d) {
                return Err(fail(
                    "dip is the music's volume under the line, a number from 0 to 1.",
                ));
            }
        }
        if let Some(w) = op.wait {
            if !w.is_finite() || !(0.0..=4.0).contains(&w) {
                return Err(fail(
                    "wait is how many seconds the music may stay out for the next downbeat, 0 to 4 (default half a bar; past it the music hits back on the next beat).",
                ));
            }
        }
        if let Some(ref lift) = op.lift {
            if matches!(lift, KeepLineLift::Mode(s) if s != "gain") {
                return Err(fail(
                    "lift is true (the song stays untouched and the line is lifted over it), \"gain\" (the same, past the lift cap by a gain stage on this line, the limiter after it) or false.",
                ));
            }
        }

        let plays: Vec<(String, String, MediaPlaybackRange)> = speech_pieces(scene, layer)
            .into_iter()
            .filter_map(|p| {
                media_playback_range(p, scene.duration)
                    .map(|r| (p.id.clone(), p.name.clone(), r))
            })
            .collect();
        if plays.is_empty() {
            return Err(fail(format!("\"{}\" does not play inside this scene.", layer.name)));
        }
        let rs = plays
            .iter()
            .map(|(_, _, r)| r.start)
            .fold(f64::INFINITY, f64::min);
        let re = plays
            .iter()
            .map(|(_, _, r)| r.end)
            .fold(f64::NEG_INFINITY, f64::max);
        (layer.name.clone(), by_sound, plays, rs, re)
    };

    // Step 2: resolve span, said words, optional sound match
    let (start, end, said, line_note, sound_info, cut_said) = {
        let scene = &document.scenes[scene_idx];
        let layer = scene.layers.iter().find(|l| l.id == op.layer_id).unwrap();
        let spoken = match op.transcript.as_ref() {
            Some(tx) if !tx.words.is_empty() => {
                let pieces = check_speech_layer(scene, Some(layer), "keep_line")?;
                speech_words(scene, &pieces, tx)
            }
            _ => Vec::new(),
        };
        let heard: Vec<WordWithProb> = if !spoken.is_empty() {
            let cleaned_spoken: Vec<_> = spoken
                .iter()
                .map(|w| {
                    let mut c = w.clone();
                    let stripped = without_glued_tag(&w.text);
                    if !stripped.is_empty() {
                        c.text = stripped;
                    }
                    c
                })
                .collect();
            let cw = caption_words_from_speech(&cleaned_spoken, &BTreeMap::new())?.words;
            cw.into_iter()
                .map(|w| {
                    let p = spoken
                        .iter()
                        .find(|s| (s.start - w.start).abs() < 1e-6)
                        .map_or(1.0, |s| s.p);
                    WordWithProb {
                        text: w.text,
                        start: w.start,
                        end: w.end,
                        p,
                    }
                })
                .collect()
        } else {
            Vec::new()
        };

        let mut start;
        let mut end;
        let mut said: Vec<WordWithProb> = Vec::new();
        let mut line_note: Option<String> = None;
        let mut sound_info: Option<KeepLineSoundInfo> = None;

        if by_sound {
            let raw_sound = op.sound.as_deref().unwrap_or("");
            let key = match_key(raw_sound);
            if key.is_empty() {
                return Err(fail(
                    "sound is a sound the clip readout lists, for example \"laughter\".",
                ));
            }
            let events = op.events.as_ref().ok_or_else(|| {
                fail(format!(
                    "{}'s sounds are not measured here ({}); give from and to.",
                    layer.name,
                    op.events_why
                        .as_deref()
                        .unwrap_or("no sound classifier on this computer")
                ))
            })?;
            let pieces = check_speech_layer(scene, Some(layer), "keep_line")?;
            let mut played: Vec<SoundEvent> = Vec::new();
            for piece in pieces {
                let Some(range) = media_playback_range(piece, scene.duration) else {
                    continue;
                };
                let file_end = range.offset + range.duration;
                for ev in events {
                    let from = ev.start.max(range.offset);
                    let to = ev.end.min(file_end);
                    if to - from >= 0.1 {
                        played.push(SoundEvent {
                            label: ev.label.clone(),
                            sure: ev.sure,
                            db: ev.db,
                            start: round3(range.start + from - range.offset),
                            end: round3(range.start + to - range.offset),
                        });
                    }
                }
            }
            let sure: Vec<SoundEvent> = played
                .iter()
                .filter(|e| e.sure >= SOUND_SURE)
                .cloned()
                .collect();
            let found_sure: Vec<SoundEvent> = sure
                .iter()
                .filter(|e| sound_matches(&e.label, &key))
                .cloned()
                .collect();
            let mut matches = if !found_sure.is_empty() {
                found_sure.clone()
            } else {
                played
                    .iter()
                    .filter(|e| sound_matches(&e.label, &key))
                    .cloned()
                    .collect()
            };
            if matches.is_empty() {
                let pool = if !sure.is_empty() { &sure } else { &played };
                let moments = sound_moments(pool);
                let hint = if moments.is_empty() {
                    "No sound was classified there; give from and to.".to_string()
                } else {
                    let list = moments
                        .iter()
                        .take(4)
                        .map(|m| format!("{} {}-{} s", m.name, round1(m.start), round1(m.end)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    format!(
                        "Heard there: {list}{}. Give one of those, or from and to.",
                        if moments.len() > 4 { ", ..." } else { "" }
                    )
                };
                return Err(fail(format!(
                    "no \"{raw_sound}\" heard where {} plays. {hint}",
                    layer.name
                )));
            }
            matches.sort_by(|a, b| b.db.total_cmp(&a.db));
            let best = matches[0].clone();
            let mut s_notes = Vec::new();
            if found_sure.is_empty() {
                s_notes.push(format!(
                    "the classifier was {} sure of {} (under {SOUND_SURE}): listen before you keep it",
                    best.sure, best.label
                ));
            }
            if matches.len() > 1 {
                let others = matches[1..]
                    .iter()
                    .take(2)
                    .map(|e| {
                        format!(
                            "{} {}-{} s",
                            e.label.replace('_', " "),
                            round1(e.start),
                            round1(e.end)
                        )
                    })
                    .collect::<Vec<_>>()
                    .join(", ");
                s_notes.push(format!("also heard {others}; from/to keeps that one"));
            }
            if !s_notes.is_empty() {
                line_note = Some(s_notes.join("; "));
            }
            start = best.start;
            end = best.end;
            sound_info = Some(KeepLineSoundInfo {
                label: best.label,
                sure: best.sure,
                db: best.db,
            });
        } else if let Some(ref line) = op.line {
            if heard.is_empty() {
                return Err(fail(format!(
                    "\"{}\" has no words heard to find \"{line}\" in; give from and to (scene seconds) and text instead.",
                    layer.name
                )));
            }
            let cw_list: Vec<CaptionWord> = heard
                .iter()
                .map(|w| CaptionWord {
                    text: w.text.clone(),
                    start: w.start,
                    end: w.end,
                })
                .collect();
            let matched = find_line(&cw_list, line).ok_or_else(|| {
                fail(format!(
                    "\"{line}\" is not said in {} in this scene. Heard there: {}. Give one of those, or from and to (scene seconds) and text.",
                    layer.name,
                    heard_lines_summary(&heard)
                ))
            })?;
            line_note = matched.note;
            start = matched.words[0].at;
            end = matched.words.last().unwrap().end;
            said = matched
                .words
                .into_iter()
                .map(|w| {
                    let p = heard
                        .iter()
                        .find(|h| (h.start - w.at).abs() < 1e-9)
                        .map_or(1.0, |h| h.p);
                    WordWithProb {
                        text: w.text,
                        start: w.at,
                        end: w.end,
                        p,
                    }
                })
                .collect();
        } else {
            let f = op.from.ok_or_else(|| fail("from is seconds on the scene's clock, a number."))?;
            let t = op.to.ok_or_else(|| fail("to is seconds on the scene's clock, a number."))?;
            if !f.is_finite() {
                return Err(fail("from is seconds on the scene's clock, a number."));
            }
            if !t.is_finite() {
                return Err(fail("to is seconds on the scene's clock, a number."));
            }
            start = f.max(range_start);
            end = t.min(range_end);
            if !(end - start >= 0.1) {
                return Err(fail(format!(
                    "from {f} to {t} is under 0.1 s of what \"{}\" plays ({} to {} s).",
                    layer.name,
                    round3(range_start),
                    round3(range_end)
                )));
            }
            said = heard
                .into_iter()
                .filter(|w| w.start >= start - 0.01 && w.start < end)
                .collect();
        }

        start = round3(start);
        end = round3(end);
        let cut_said = if by_sound {
            None
        } else {
            line_cut_off(&plays_meta, start, end, op.transcript.as_ref().map(|t| t.words.as_slice()))
        };
        (start, end, said, line_note, sound_info, cut_said)
    };

    // Next kept line in scene (for subtitle ceiling)
    let next_line = document.scenes[scene_idx]
        .layers
        .iter()
        .filter(|l| l.animations.iter().any(is_line_mark))
        .flat_map(kept_ranges)
        .map(|r| r.start)
        .filter(|&t| t > end + 0.001)
        .fold(f64::INFINITY, f64::min);

    // Step 3: apply silenceAround animations on every piece
    struct KeptPiece {
        id: String,
        play: MediaPlaybackRange,
        ranges: Vec<KeptRange>,
        volume: f64,
    }
    let scene_duration = document.scenes[scene_idx].duration;
    let mut kept: Vec<KeptPiece> = Vec::with_capacity(plays_meta.len());
    for (pid, _, play) in &plays_meta {
        let layer = document.scenes[scene_idx]
            .layers
            .iter_mut()
            .find(|l| l.id == *pid)
            .unwrap();
        let from = start.max(play.start);
        let to = end.min(play.end);
        let volume = if layer.volume > 0.0 { layer.volume } else { 1.0 };
        let mut raw_ranges = kept_ranges(layer);
        if to - from > SHORTEST {
            raw_ranges.push(KeptRange {
                start: from,
                end: to,
                sound: sound_info.is_some(),
            });
        }
        let merged_ranges = merge_kept_ranges(raw_ranges);
        layer.volume = volume;
        let mut retained: Vec<Animation> = layer
            .animations
            .iter()
            .filter(|a| {
                !is_line_mark(a)
                    || (a.name() == LINE_LEVEL_NAME
                        && (a.start() + anim_duration(a) < start - UP_PAD - 0.01
                            || a.start() > end + DOWN_PAD + 0.01))
            })
            .cloned()
            .collect();
        retained.extend(silence_around(&merged_ranges, volume, scene_duration));
        layer.animations = retained;
        kept.push(KeptPiece {
            id: pid.clone(),
            play: *play,
            ranges: merged_ranges,
            volume,
        });
    }

    let owner_idx = kept
        .iter()
        .position(|k| k.play.start <= start + 0.001 && start < k.play.end)
        .or_else(|| kept.iter().position(|k| !k.ranges.is_empty()))
        .unwrap_or(0);
    let owner_id = kept[owner_idx].id.clone();
    let owner_play = kept[owner_idx].play;
    let owner_volume = kept[owner_idx].volume;
    let owner_kept_count = kept[owner_idx].ranges.len();
    let kept_ids: HashSet<String> = kept.iter().map(|k| k.id.clone()).collect();

    let mut notes: Vec<String> = Vec::new();
    if let Some(n) = line_note {
        notes.push(n);
    }

    // Step 4: subtitle handling
    let heard_text = said
        .iter()
        .map(|w| w.text.as_str())
        .collect::<Vec<_>>()
        .join(" ")
        .trim()
        .to_string();
    let differs = op
        .text
        .as_ref()
        .is_some_and(|t| !heard_text.is_empty() && match_key(&heard_text) != match_key(t));
    if differs {
        let ht: String = if heard_text.chars().count() > 80 {
            format!("{}...", heard_text.chars().take(80).collect::<String>())
        } else {
            heard_text.clone()
        };
        let tx = op.text.as_deref().unwrap();
        let ut: String = if tx.chars().count() > 80 {
            format!("{}...", tx.chars().take(80).collect::<String>())
        } else {
            tx.to_string()
        };
        notes.push(format!(
            "kino heard \"{ht}\" in that stretch; the subtitle shows your text \"{ut}\""
        ));
    }

    let sub_name = op
        .name
        .clone()
        .unwrap_or_else(|| format!("line-at-{}s", round1(start)));
    let titled = op.subtitle != Some(false) && !(sound_info.is_some() && op.text.is_none());
    let mut subtitle_report: Option<CaptionsReport> = None;
    let mut standing_name: Option<String> = None;

    if titled {
        let groups = caption_groups(&document.scenes[scene_idx], start, end);
        let shown_over = subtitles_over(&groups, &said);
        let as_is = if op.text.is_none() && op.name.is_none() {
            shown_over.first()
        } else {
            None
        };
        if let Some(standing) = as_is {
            standing_name = Some(standing.name.clone());
            let quote = if standing.text.chars().count() > 60 {
                format!("{}...", standing.text.chars().take(60).collect::<String>())
            } else {
                standing.text.clone()
            };
            notes.push(format!(
                "the subtitle {} (\"{quote}\") already shows over this line, so it stays and no new one is made; {}",
                standing.name, standing.change
            ));
        } else {
            let look = op.look.clone().unwrap_or_else(|| "subtitle".to_string());
            if let Some(other) = shown_over.iter().find(|s| s.name != sub_name) {
                let preview: String = other.text.chars().take(60).collect();
                notes.push(format!(
                    "the subtitle {} (\"{preview}\") also shows over this line; {} instead",
                    other.name, other.change
                ));
            }
            if let Some(track) = groups.iter().find(|g| {
                !g.over.is_empty()
                    && g.is_root_group
                    && g.name != sub_name
                    && !shown_over.iter().any(|s| s.name == g.name)
            }) {
                let preview: String = track
                    .over
                    .iter()
                    .map(|(_, t)| t.as_str())
                    .collect::<Vec<_>>()
                    .join(" ")
                    .chars()
                    .take(60)
                    .collect();
                notes.push(format!(
                    "the caption group {} (\"{preview}\", other words than heard here) also show over this line; subtitle:false keeps them alone",
                    track.name
                ));
            }
            let next_on = groups
                .iter()
                .filter(|g| g.name != sub_name)
                .flat_map(|g| g.starts.iter().copied())
                .filter(|&t| t > end + 0.001)
                .fold(next_line, f64::min);

            if let Some(ref custom_text) = op.text {
                let read_end = scene_duration.min(round3(end.max(
                    start + (custom_text.chars().count() as f64 / 20.0).max(5.0 / 6.0) + 0.02,
                )));
                if read_end > end {
                    let into = if read_end > next_on - CAPTION_GAP + 0.001 {
                        format!(
                            ", into what comes on at {} s (the next line or subtitle)",
                            round3(next_on)
                        )
                    } else {
                        String::new()
                    };
                    notes.push(format!(
                        "the subtitle stays up to {read_end} s so it can be read{into}"
                    ));
                }
                let cap_op = AddCaptionsOp {
                    scene_id: op.scene_id.clone(),
                    text: Some(custom_text.clone()),
                    format: Some(SubtitleFormat::Text),
                    start: Some(start),
                    end: Some(read_end),
                    look: Some(look),
                    name: Some(sub_name.clone()),
                    ..AddCaptionsOp::default()
                };
                subtitle_report = Some(apply_add_captions(document, &cap_op, 30.0, None, measurer)?);
            } else if !said.is_empty() {
                let until = round3(
                    scene_duration.min(end.max((end + DOWN_PAD).min(next_on - CAPTION_GAP))),
                );
                let cw: Vec<CaptionWord> = said
                    .iter()
                    .map(|w| CaptionWord {
                        text: w.text.clone(),
                        start: w.start,
                        end: w.end,
                    })
                    .collect();
                let cap_op = AddCaptionsOp {
                    scene_id: op.scene_id.clone(),
                    words: Some(cw),
                    look: Some(look),
                    name: Some(sub_name.clone()),
                    ..AddCaptionsOp::default()
                };
                subtitle_report = Some(apply_add_captions(
                    document,
                    &cap_op,
                    30.0,
                    Some((start, until)),
                    measurer,
                )?);
                let mean_p = said.iter().map(|w| w.p).sum::<f64>() / said.len() as f64;
                if said.len() < 2
                    || mean_p < LINE_SURE
                    || said.iter().any(|w| w.p < LOW_CONFIDENCE)
                {
                    let shown_words = said
                        .iter()
                        .take(6)
                        .map(|w| format!("{} p {}", w.text, round2(w.p)))
                        .collect::<Vec<_>>()
                        .join(", ");
                    notes.push(format!(
                        "the subtitle shows {} the transcript heard there ({shown_words}{}; a clip line needs 2 or more words at mean p {LINE_SURE}); if the clip says other words, text:\"<the words said>\" puts them on the subtitle",
                        if said.len() == 1 {
                            "the 1 word".to_string()
                        } else {
                            format!("the {} words", said.len())
                        },
                        if said.len() > 6 { ", ..." } else { "" }
                    ));
                }
            } else {
                notes.push(
                    "no words were heard in that stretch, so there is no subtitle: give text (what is said) to add one"
                        .to_string(),
                );
            }
        }
    }

    // Step 5: locate music layer
    let music_choice: Result<Option<String>, String> = if op.duck_none {
        Err("duck is none".to_string())
    } else if let Some(ref did) = op.duck_id {
        let scene = &document.scenes[scene_idx];
        let found = scene
            .layers
            .iter()
            .find(|l| l.id == *did)
            .ok_or_else(|| fail(format!("duck: layer {did} was not found in this scene.")))?;
        if !matches!(found.layer_type, LayerType::Audio | LayerType::Video) {
            return Err(fail(format!("duck: \"{}\" has no sound.", found.name)));
        }
        if found.id == op.layer_id {
            return Err(fail(
                "duck: the music is another layer than the one with the line.",
            ));
        }
        Ok(Some(found.id.clone()))
    } else {
        let scene = &document.scenes[scene_idx];
        let sounds: Vec<&Layer> = scene
            .layers
            .iter()
            .filter(|l| {
                l.layer_type == LayerType::Audio && l.id != op.layer_id && !l.src.is_empty()
            })
            .collect();
        let found = sounds
            .iter()
            .find(|l| is_music_name(&l.name))
            .copied()
            .or_else(|| if sounds.len() == 1 { Some(sounds[0]) } else { None });
        match found {
            Some(l) => Ok(Some(l.id.clone())),
            None => Err("no music layer found (name one in duck)".to_string()),
        }
    };

    let lifting = op.lift.as_ref().is_some_and(KeepLineLift::is_lifting);
    let is_gain_lift = op.lift.as_ref().is_some_and(KeepLineLift::is_gain);
    if lifting && (op.dip.is_some() || op.dropout == Some(true)) {
        notes.push(format!(
            "lift:{} is set aside: the {} given takes the music down under the line",
            op.lift.as_ref().unwrap().label(),
            if op.dropout == Some(true) {
                "dropout"
            } else {
                "dip"
            }
        ));
    }

    let other_line = kept.iter().any(|k| {
        k.ranges
            .iter()
            .any(|r| !r.sound && (r.end < start - 0.01 || r.start > end + 0.01))
    });
    if !other_line {
        for k in &kept {
            if let Some(l) = document.scenes[scene_idx]
                .layers
                .iter_mut()
                .find(|l| l.id == k.id)
            {
                l.voice_lift = None;
                if l.voice_level.is_some_and(|v| v > 0.0) {
                    l.voice_level = Some(0.0);
                }
            }
        }
    }

    // Step 6: music mixing (mixLineWithMusic)
    let mut duck_receipt: Option<DuckAudioReceipt> = None;
    let mut mix_info: Option<KeepLineMixInfo> = None;
    let mut gain_said: Option<GainStageInfo> = None;
    let mut ways_str: Option<String> = None;
    let mut way_name: Option<String> = None;
    let mut bed_said: Option<SharedBedInfo> = None;
    let mut drop_said: Option<DropReturnInfo> = None;
    let mut chain_said: Option<String> = None;
    let mut levels_link: Option<KeepLineLevelsLink> = None;
    let mut resolved_music_id: Option<String> = None;

    match music_choice {
        Err(reason) => {
            for k in &kept {
                if let Some(l) = document.scenes[scene_idx]
                    .layers
                    .iter_mut()
                    .find(|l| l.id == k.id)
                {
                    l.voice_level = None;
                }
            }
            notes.push(format!("the music does not dip: {reason}"));
        }
        Ok(Some(music_id)) => {
            resolved_music_id = Some(music_id.clone());
            let music_level = document.scenes[scene_idx]
                .layers
                .iter()
                .find(|l| l.id == music_id)
                .map_or(1.0, |l| l.volume);
            let music_name = document.scenes[scene_idx]
                .layers
                .iter()
                .find(|l| l.id == music_id)
                .map(|l| l.name.clone())
                .unwrap_or_default();

            let mut over_pair = {
                let scene = &document.scenes[scene_idx];
                let owner = scene.layers.iter().find(|l| l.id == owner_id).unwrap();
                let music = scene.layers.iter().find(|l| l.id == music_id).unwrap();
                line_over_music_at(
                    scene,
                    owner,
                    owner_volume,
                    music,
                    start,
                    end,
                    &op.levels,
                    op.dropout == Some(true),
                )
            };
            let is_own_sound = sound_info.is_some();
            if is_own_sound {
                if let Some((ref mut over, ref measured)) = over_pair {
                    if op.dip.is_none() && op.dropout.is_none() {
                        over.dip_db = sound_room(measured.line, measured.under);
                    }
                    over.short = None;
                }
            }

            let ways = if !is_own_sound {
                over_pair.as_ref().and_then(|(_, m)| line_ways(*m))
            } else {
                None
            };
            let asked = op.dip.is_some() || op.dropout.is_some();
            let untouched = lifting && !asked;
            let mut way: Option<&'static str> = if untouched {
                ways.as_ref().map(|w| {
                    if is_gain_lift && w.gain.is_some() {
                        "gain"
                    } else {
                        "lift"
                    }
                })
            } else if !asked && !is_own_sound {
                ways.as_ref().and_then(|w| {
                    if w.lift.short == 0.0 {
                        Some("lift")
                    } else if w.dip.is_some() {
                        Some("dip")
                    } else {
                        None
                    }
                })
            } else {
                None
            };

            if untouched && ways.is_none() {
                notes.push(format!(
                    "song untouched (lift:{}); the {}",
                    op.lift.as_ref().unwrap().label(),
                    if is_own_sound {
                        "sound keeps its own level"
                    } else {
                        "line or the music is not measured, so the line plays at its own level"
                    }
                ));
            }
            if untouched && ways.as_ref().is_some_and(|w| is_gain_lift && w.gain.is_none()) {
                notes.push(
                    "no gain stage: the lift alone reaches the aim, so lift:\"gain\" works as lift:true"
                        .to_string(),
                );
            }

            let gain_stage: Option<GainStageInfo> = ways.as_ref().and_then(|w| {
                let g = w.gain.as_ref()?;
                let (_, measured) = over_pair.as_ref()?;
                let owner = document.scenes[scene_idx]
                    .layers
                    .iter()
                    .find(|l| l.id == owner_id)?;
                let noise_raw = op.levels.get(&owner_id).and_then(|c| {
                    noise_under(
                        c,
                        &[TimeSpan {
                            start: media_sound_time(owner, start),
                            end: media_sound_time(owner, end),
                        }],
                    )
                });
                Some(GainStageInfo {
                    db: g.db,
                    line: [measured.line, g.reach],
                    noise: noise_raw.map(|n| {
                        [
                            round1(n + db_from_volume(owner_volume)),
                            round1(n + db_from_volume(owner_volume) + g.db),
                        ]
                    }),
                })
            });

            let mut out = op.dropout == Some(true);
            let mut too_quiet: Option<(LineOverMusicResult, LineOverMusicInput)> = None;
            if way.is_none()
                && !untouched
                && !out
                && !asked
                && over_pair.as_ref().is_some_and(|(o, _)| o.short.is_some())
            {
                too_quiet = over_pair.clone();
                out = true;
                let refreshed = {
                    let scene = &document.scenes[scene_idx];
                    let owner = scene.layers.iter().find(|l| l.id == owner_id).unwrap();
                    let music = scene.layers.iter().find(|l| l.id == music_id).unwrap();
                    line_over_music_at(
                        scene,
                        owner,
                        owner_volume,
                        music,
                        start,
                        end,
                        &op.levels,
                        true,
                    )
                };
                if refreshed.is_some() {
                    over_pair = refreshed;
                }
            }

            let way_dip = if way == Some("dip") {
                let d_db = ways.as_ref().unwrap().dip.as_ref().unwrap().dip_db;
                round3((music_level * 10f64.powf(d_db / 20.0)).clamp(0.0, music_level))
            } else {
                music_level
            };
            let out_bed = if out && op.dip.is_none() {
                over_pair.as_ref().map(|(o, m)| {
                    (o.heard - LINE_OVER_BED - m.under).clamp(BED_LOWEST, 0.0)
                })
            } else {
                None
            };
            let dip = if way.is_some() {
                way_dip
            } else if untouched {
                music_level
            } else if out {
                op.dip.unwrap_or_else(|| match out_bed {
                    None => 0.0,
                    Some(ob) => round3(music_level * 10f64.powf(ob / 20.0)),
                })
            } else {
                op.dip.unwrap_or_else(|| match &over_pair {
                    Some((o, _)) => {
                        round3((music_level * 10f64.powf(o.dip_db / 20.0)).clamp(0.0, music_level))
                    }
                    None => round3(music_level * DEFAULT_DIP),
                })
            };

            let out_said = if !out {
                None
            } else if dip > 0.001 {
                let detail = match out_bed {
                    None => ", given".to_string(),
                    Some(ob) if ob <= BED_LOWEST => {
                        format!(": held at {BED_LOWEST} dB, the lowest bed still heard (a starting guess)")
                    }
                    Some(_) => format!(": {LINE_OVER_BED} LU under the line, measured"),
                };
                Some(format!(
                    "the music at a bed of {dip} under the line ({} dB{detail}); dropout:true with dip:0 takes it out",
                    round1(db_from_volume(dip / music_level))
                ))
            } else {
                Some("music out under the line".to_string())
            };
            if dip > music_level {
                notes.push(format!(
                    "dip {dip} is above the music's volume {music_level}, so the music gets louder under the line"
                ));
            }

            let mut way_note_idx: Option<usize> = None;
            let apply_way_level = |scene: &mut Scene,
                                   chosen: &str,
                                   why: &str,
                                   notes: &mut Vec<String>,
                                   way_note_idx: &mut Option<usize>,
                                   gain_said: &mut Option<GainStageInfo>|
             -> KeepLineMixInfo {
                let w = ways.as_ref().unwrap();
                let (_, measured) = over_pair.as_ref().unwrap();
                let (reach, over_lu, headroom, dip_db_used) = match chosen {
                    "dip" => {
                        let d = w.dip.as_ref().unwrap();
                        (d.reach, d.over, d.headroom, d.dip_db)
                    }
                    "gain" => {
                        let g = w.gain.as_ref().unwrap();
                        (g.reach, g.over, g.headroom, 0.0)
                    }
                    _ => (w.lift.reach, w.lift.over, w.lift.headroom, 0.0),
                };
                let max_vl = if chosen == "gain" {
                    GAIN_STAGE_MAX_DB
                } else {
                    0.0
                };
                let target_vl = round1((reach - db_from_volume(owner_volume)).clamp(-60.0, max_vl));
                for k in &kept {
                    if let Some(l) = scene.layers.iter_mut().find(|l| l.id == k.id) {
                        l.voice_level = Some(target_vl);
                        if chosen == "gain" {
                            let g_db = w.gain.as_ref().unwrap().db;
                            let lift_val = GAIN_STAGE_MAX_DB.min((g_db * 10.0).ceil() / 10.0 + 0.1);
                            l.voice_lift = Some(l.voice_lift.unwrap_or(0.0).max(lift_val));
                        }
                    }
                }
                let bed = measured.under + dip_db_used;
                let total = round1(power_sum(&[reach, bed]));
                let room_str = |hr: Option<f64>| -> String {
                    match hr {
                        Some(h) => format!(
                            ", {} dB {} the song's loudest moment",
                            h.abs(),
                            if h >= 0.0 { "under" } else { "over" }
                        ),
                        None => String::new(),
                    }
                };
                let text = match chosen {
                    "gain" => {
                        let gs = gain_stage.as_ref().unwrap();
                        *gain_said = Some(gs.clone());
                        format!(
                            "song untouched: {}, {} LU over the song{}; the master limiter after it",
                            gain_words(gs),
                            signed_str(over_lu),
                            room_str(headroom)
                        )
                    }
                    "lift" => {
                        let prefix = if why.is_empty() {
                            "song untouched: "
                        } else {
                            why
                        };
                        let short_part = if w.lift.short > 0.0 {
                            format!(" ({} LU short of +{LINE_OVER_BED})", w.lift.short)
                        } else {
                            String::new()
                        };
                        let gain_part = gain_stage
                            .as_ref()
                            .map(|gs| {
                                format!(
                                    "; lift:\"gain\" reaches {} LU: {}, the master limiter after it",
                                    signed_str(w.gain.as_ref().unwrap().over),
                                    gain_words(gs)
                                )
                            })
                            .unwrap_or_default();
                        format!(
                            "{prefix}the line is lifted x{} to {reach} LUFS, {} LU over the song{short_part}{}{gain_part}",
                            w.lift.factor,
                            signed_str(over_lu),
                            room_str(w.lift.headroom)
                        )
                    }
                    _ => {
                        let d = w.dip.as_ref().unwrap();
                        format!(
                            "the lift alone reaches {} LU over the song ({} LU short of +{LINE_OVER_BED} within the headroom), so the shallowest dip that reaches it: dip {dip} ({} dB) with the line at {reach} LUFS, {} LU over",
                            signed_str(w.lift.over),
                            w.lift.short,
                            d.dip_db,
                            signed_str(over_lu)
                        )
                    }
                };
                match *way_note_idx {
                    Some(i) => notes[i] = text,
                    None => {
                        *way_note_idx = Some(notes.len());
                        notes.push(text);
                    }
                }
                KeepLineMixInfo {
                    line: Some(reach),
                    sound: None,
                    music: None,
                    around: measured.around,
                    under: total,
                    change: measured.around.map(|a| round1(total - a)),
                }
            };

            if is_own_sound && over_pair.is_some() {
                for k in &kept {
                    if !k.ranges.iter().any(|r| !r.sound) {
                        if let Some(l) = document.scenes[scene_idx]
                            .layers
                            .iter_mut()
                            .find(|l| l.id == k.id)
                        {
                            l.voice_level = None;
                        }
                    }
                }
                let (_, measured) = over_pair.as_ref().unwrap();
                let dip_db = if out {
                    f64::NEG_INFINITY
                } else {
                    db_from_volume(dip / music_level)
                };
                let total = if dip_db.is_finite() {
                    round1(power_sum(&[measured.line, measured.under + dip_db]))
                } else {
                    round1(measured.line)
                };
                mix_info = Some(KeepLineMixInfo {
                    line: None,
                    sound: Some(measured.line),
                    music: Some(measured.under),
                    around: measured.around,
                    under: total,
                    change: measured.around.map(|a| round1(total - a)),
                });
                let desc = if out {
                    "music out under it".to_string()
                } else if dip >= music_level {
                    format!(
                        "not masked ({LINE_OVER_BED} LU or more over it), so the music stays; dip:<0 to 1> or dropout:true makes room anyway"
                    )
                } else {
                    format!(
                        "the music makes room: dip {dip} ({} dB) puts it {LINE_OVER_BED} LU under the sound",
                        round1(dip_db)
                    )
                };
                notes.push(format!(
                    "sound kept at its own {} LUFS over the music at {} LUFS ({} LU); {desc}",
                    measured.line,
                    measured.under,
                    round1(measured.line - measured.under)
                ));
            } else if let Some(chosen) = way {
                mix_info = Some(apply_way_level(
                    &mut document.scenes[scene_idx],
                    chosen,
                    "",
                    &mut notes,
                    &mut way_note_idx,
                    &mut gain_said,
                ));
            } else if let Some((ref over, ref measured)) = over_pair {
                let target_vl = round1(over.target - db_from_volume(owner_volume));
                for k in &kept {
                    if let Some(l) = document.scenes[scene_idx]
                        .layers
                        .iter_mut()
                        .find(|l| l.id == k.id)
                    {
                        l.voice_level = Some(target_vl);
                    }
                }
                let given_over = if op.dip.is_some() && !out {
                    line_over_music(*measured, Some(db_from_volume(dip / music_level)), false)
                        .unwrap_or_else(|| over.clone())
                } else {
                    over.clone()
                };
                let total = if out && dip > 0.001 {
                    round1(power_sum(&[
                        given_over.heard,
                        measured.under + db_from_volume(dip / music_level),
                    ]))
                } else {
                    given_over.total
                };
                let change = measured.around.map(|a| round1(total - a));
                mix_info = Some(KeepLineMixInfo {
                    line: Some(given_over.heard),
                    sound: None,
                    music: None,
                    around: measured.around,
                    under: total,
                    change,
                });
                let around_str = measured
                    .around
                    .map_or_else(|| "null".to_string(), |a| format!("{a}"));
                notes.push(format!(
                    "line leveled to {} LUFS against the music around it ({around_str}); {}",
                    given_over.heard,
                    if out {
                        out_said.clone().unwrap_or_default()
                    } else {
                        format!("dip {dip} ({} dB)", round1(given_over.dip_db))
                    }
                ));
                if let Some((ref tq, ref tqm)) = too_quiet {
                    let hold = tq.hold_db.filter(|h| h.is_finite()).map(|h| {
                        let hold_v = round3(music_level * 10f64.powf(h / 20.0));
                        let buried = round1(tqm.under + h - tq.heard);
                        (hold_v, buried)
                    });
                    let hold_part = hold
                        .map(|(hv, buried)| {
                            format!(
                                "; dip:{hv} keeps the music in and holds the mix, the line {buried} LU under the music"
                            )
                        })
                        .unwrap_or_default();
                    let gain_part = gain_stage
                        .as_ref()
                        .map(|gs| {
                            format!(
                                "; lift:\"gain\" keeps the song untouched with {}, {} LU over the song, the master limiter after it",
                                gain_words(gs),
                                signed_str(ways.as_ref().unwrap().gain.as_ref().unwrap().over)
                            )
                        })
                        .unwrap_or_default();
                    let tq_around = tqm
                        .around
                        .map_or_else(|| "null".to_string(), |a| format!("{a}"));
                    notes.push(format!(
                        "the line is {} LU short of the music at the +{MAX_LEVEL_DB} dB lift (it reaches {} LUFS, the music around it {tq_around}), so {}{hold_part}{gain_part}",
                        tq.short.unwrap_or(0.0),
                        tq.heard,
                        if dip > 0.001 {
                            format!("a dip cannot hold it: the music sits at a bed of {dip} under it")
                        } else {
                            "the music goes out under it".to_string()
                        }
                    ));
                }
            } else {
                for k in &kept {
                    if let Some(l) = document.scenes[scene_idx]
                        .layers
                        .iter_mut()
                        .find(|l| l.id == k.id)
                    {
                        l.voice_level = None;
                    }
                }
            }

            if over_pair.is_none() && !untouched && op.dip.is_none() && op.dropout != Some(true) {
                notes.push(format!(
                    "the music dips to {dip} under the line ({DEFAULT_DIP} of its volume {music_level}, about 3 dB; not measured); dip:<0 to 1> sets it"
                ));
            }

            // Apply music dip unless lift/untouched/unmasked sound
            if way != Some("lift")
                && !untouched
                && !(is_own_sound && !out && dip >= music_level)
            {
                let mut speech_map: HashMap<String, Transcript> = HashMap::new();
                let mut under_ids: Vec<String> = Vec::new();
                for k in &kept {
                    if k.play.start < end && k.play.end > start {
                        let layer = document.scenes[scene_idx]
                            .layers
                            .iter()
                            .find(|l| l.id == k.id)
                            .unwrap();
                        under_ids.push(k.id.clone());
                        speech_map.insert(
                            k.id.clone(),
                            Transcript {
                                words: vec![TranscriptWord {
                                    text: "line".to_string(),
                                    start: round3(media_sound_time(layer, start.max(k.play.start))),
                                    end: round3(media_sound_time(layer, end.min(k.play.end))),
                                    p: 1.0,
                                    cut: None,
                                    unclear: false,
                                }],
                                ..Transcript::default()
                            },
                        );
                    }
                }

                let back = {
                    let scene = &document.scenes[scene_idx];
                    let music = scene.layers.iter().find(|l| l.id == music_id).unwrap();
                    let secs = section_cues(document.cues.as_deref().unwrap_or(&[]));
                    return_time(
                        scene,
                        music,
                        op.beats.get(&music_id),
                        end,
                        out,
                        op.wait,
                        &secs,
                    )
                };
                let fade_up = back.as_ref().map(|(at, _, _, _)| round3(at - end));

                let piece_ids = song_piece_ids(&document.scenes[scene_idx], &music_id);
                let before_anims: Vec<(String, Vec<Animation>)> = piece_ids
                    .iter()
                    .filter_map(|pid| {
                        document.scenes[scene_idx]
                            .layers
                            .iter()
                            .find(|l| l.id == *pid)
                            .map(|l| (pid.clone(), l.animations.clone()))
                    })
                    .collect();
                let churned_before = {
                    let scene = &document.scenes[scene_idx];
                    let music = scene.layers.iter().find(|l| l.id == music_id).unwrap();
                    churn_run(music, scene).is_some()
                };

                let duck_op = DuckAudioOp {
                    scene_id: op.scene_id.clone(),
                    layer_id: music_id.clone(),
                    under: under_ids.clone(),
                    to: Some(dip),
                    fade: None,
                    fade_up,
                    replace: false,
                    own_line: true,
                    payoff_stop: op.dip.is_none(),
                    join: None,
                    speech: speech_map.clone(),
                    levels: HashMap::new(),
                };
                let mut duck = Some(apply_duck_audio(document, &duck_op)?);

                let mut churn = if way == Some("dip") && !churned_before {
                    let scene = &document.scenes[scene_idx];
                    let music = scene.layers.iter().find(|l| l.id == music_id).unwrap();
                    churn_run(music, scene)
                } else {
                    None
                };

                if let Some(ref churn_turns) = churn {
                    let spread = round1(
                        churn_turns.last().unwrap().time - churn_turns[0].time,
                    );
                    let turns_msg = format!(
                        "a dip of its own here would turn {music_name}'s level {} times in {spread} s (volume_churn)",
                        churn_turns.len()
                    );
                    for (pid, anims) in &before_anims {
                        if let Some(l) = document.scenes[scene_idx]
                            .layers
                            .iter_mut()
                            .find(|l| l.id == *pid)
                        {
                            l.animations = anims.clone();
                        }
                    }
                    let near = {
                        let scene = &document.scenes[scene_idx];
                        let head_layer = piece_ids
                            .first()
                            .and_then(|id| scene.layers.iter().find(|l| l.id == *id))
                            .unwrap();
                        earlier_dips(head_layer, scene.duration)
                            .into_iter()
                            .map(|d| {
                                let g = if d.end <= start {
                                    start - d.end
                                } else if d.start >= end {
                                    d.start - end
                                } else {
                                    0.0
                                };
                                (d, g)
                            })
                            .filter(|(_, g)| *g <= JOIN_MAX_GAP)
                            .min_by(|a, b| a.1.total_cmp(&b.1))
                    };
                    let has_near = near.is_some();
                    if let Some((near_dip, near_gap)) = near {
                        let join_op = DuckAudioOp {
                            join: Some(round3(near_gap + DUCK_FADE_DOWN + 0.05)),
                            payoff_stop: true,
                            ..duck_op.clone()
                        };
                        duck = Some(apply_duck_audio(document, &join_op)?);
                        let still_churn = {
                            let scene = &document.scenes[scene_idx];
                            let music = scene.layers.iter().find(|l| l.id == music_id).unwrap();
                            churn_run(music, scene)
                        };
                        if still_churn.is_some() {
                            for (pid, anims) in &before_anims {
                                if let Some(l) = document.scenes[scene_idx]
                                    .layers
                                    .iter_mut()
                                    .find(|l| l.id == *pid)
                                {
                                    l.animations = anims.clone();
                                }
                            }
                            churn = still_churn;
                        } else {
                            let shared_vol = {
                                let music = document.scenes[scene_idx]
                                    .layers
                                    .iter()
                                    .find(|l| l.id == music_id)
                                    .unwrap();
                                round3(volume_at(music, (start + end) / 2.0))
                            };
                            let d_reach = ways.as_ref().unwrap().dip.as_ref().unwrap().reach;
                            let (_, measured) = over_pair.as_ref().unwrap();
                            let over_bed = round1(
                                d_reach
                                    - (measured.under + db_from_volume(shared_vol / music_level)),
                            );
                            if let Some(wi) = way_note_idx {
                                notes[wi] = format!(
                                    "{turns_msg}, so the line shares the dip at {}-{} s: one dip at {shared_vol} under both, the line at {d_reach} LUFS, {} LU over the song there (measured)",
                                    round2(near_dip.start),
                                    round2(near_dip.end),
                                    signed_str(over_bed)
                                );
                            }
                            let total = round1(power_sum(&[
                                d_reach,
                                measured.under + db_from_volume(shared_vol / music_level),
                            ]));
                            if let Some(ref mut m) = mix_info {
                                m.under = total;
                                m.change = measured.around.map(|a| round1(total - a));
                            }
                            way = Some("shared");
                            churn = None;
                        }
                    }
                    if churn.is_some() {
                        duck = None;
                        out = false;
                        way = Some("lift");
                        let why = format!(
                            "{}{}, so the song stays untouched: ",
                            turns_msg.replace("a dip of its own here", "a dip here"),
                            if has_near {
                                " (and sharing the dip next to it too)"
                            } else {
                                ""
                            }
                        );
                        mix_info = Some(apply_way_level(
                            &mut document.scenes[scene_idx],
                            "lift",
                            &why,
                            &mut notes,
                            &mut way_note_idx,
                            &mut gain_said,
                        ));
                    }
                }

                if let Some(ref d) = duck {
                    if let Some(ref payoff) = d.payoff {
                        notes.push(payoff.clone());
                    }
                }
                if out {
                    if let Some((at, _, _, _)) = back {
                        hit_back(&mut document.scenes[scene_idx], &music_id, end, at);
                    }
                }
                if out && duck.is_some() {
                    if let Some((gap_span, shared_bed, shared_note)) = share_bed(
                        &mut document.scenes[scene_idx],
                        &music_id,
                        &op.levels,
                        start,
                        end,
                        &kept_ids,
                        dip <= 0.001,
                        op.dip.is_some(),
                    ) {
                        notes.push(shared_note);
                        if let Some((gs, ge)) = gap_span {
                            bed_said = Some(SharedBedInfo {
                                at: [gs, ge],
                                bed: shared_bed.unwrap_or(0.0),
                            });
                        }
                        if let Some(sb) = shared_bed {
                            if let Some(ref mut d) = duck {
                                d.to = sb;
                                d.summary = d
                                    .summary
                                    .replace(" ducked to 0 at ", &format!(" ducked to {sb} at "));
                            }
                            bed_wording(&mut notes, sb);
                            if let (Some(m), Some((_, measured))) =
                                (mix_info.as_mut(), over_pair.as_ref())
                            {
                                if let Some(ml) = m.line {
                                    let total = round1(power_sum(&[
                                        ml,
                                        measured.under + db_from_volume(sb / music_level),
                                    ]));
                                    m.under = total;
                                    m.change = m.around.map(|a| round1(total - a));
                                }
                            }
                        }
                    }
                }

                let (music_out, up_at) = {
                    let music = document.scenes[scene_idx]
                        .layers
                        .iter()
                        .find(|l| l.id == music_id)
                        .unwrap();
                    let mo = volume_at(music, (start + end) / 2.0) <= 0.001;
                    let ua = music
                        .animations
                        .iter()
                        .filter(|a| {
                            a.name() == DUCK_NAME_UP
                                && a.start() + anim_duration(a) >= end - 0.01
                        })
                        .map(|a| a.start() + anim_duration(a))
                        .fold(f64::INFINITY, f64::min);
                    (mo, ua.is_finite().then(|| round3(ua)))
                };

                if let Some((back_at, back_kind, ref back_name, back_downbeat)) = back {
                    if out
                        && back_kind == "section"
                        && up_at.is_some_and(|u| (u - back_at).abs() <= 0.02)
                    {
                        let line_tuple = mix_info
                            .as_ref()
                            .and_then(|m| m.line.or(m.sound))
                            .map(|h| (start, end, h));
                        let before_cue = mix_over(
                            op.levels.get(&music_id),
                            &document.scenes[scene_idx],
                            &piece_ids,
                            line_tuple,
                            back_at - RISE_WINDOW,
                            back_at,
                        );
                        let after_cue = mix_over(
                            op.levels.get(&music_id),
                            &document.scenes[scene_idx],
                            &piece_ids,
                            line_tuple,
                            back_at,
                            back_at + RISE_WINDOW,
                        );
                        let rise_part = match (before_cue, after_cue) {
                            (Some(b), Some(a)) => {
                                let r = round1(a - b);
                                drop_said = Some(DropReturnInfo {
                                    at: back_at,
                                    cue: back_name.clone().unwrap_or_default(),
                                    before: b,
                                    after: a,
                                    rise: r,
                                });
                                format!(
                                    ": {} LU there ({b} to {a} LUFS, {RISE_WINDOW} s each side, measured)",
                                    signed_str(r)
                                )
                            }
                            _ => " (not measured)".to_string(),
                        };
                        notes.push(format!(
                            "the music stays {} until the song's {} at {back_at} s, {} s after the line's last word, and hits back on it{rise_part}",
                            if music_out { "out" } else { "at its bed" },
                            back_name.as_deref().unwrap_or("section"),
                            round2(back_at - end)
                        ));
                    } else if out && up_at.is_some_and(|u| u < back_at - 0.02) {
                        let u = up_at.unwrap();
                        notes.push(format!(
                            "the music {} and is back by {u} s ({} s {} the line ends): the dip ends on the song's section cue there, not on the beat at {back_at} s",
                            if music_out {
                                "drops out for the line"
                            } else {
                                "sits at its bed under the line"
                            },
                            round1((u - end).abs()),
                            if u >= end { "after" } else { "before" }
                        ));
                    } else if out && back_kind == "beat" {
                        let db_part = back_downbeat
                            .map(|db_t| {
                                let wait_hint = if db_t - end <= 4.0 {
                                    format!(
                                        ": wait:{} waits for it",
                                        4.0_f64.min(((db_t - end) * 10.0).ceil() / 10.0)
                                    )
                                } else {
                                    String::new()
                                };
                                format!(
                                    "; the downbeat at {db_t} s is {} s after{wait_hint}",
                                    round1(db_t - end)
                                )
                            })
                            .unwrap_or_default();
                        notes.push(format!(
                            "the music {} and hits back on the beat at {back_at} s ({} s after the line{db_part})",
                            if music_out {
                                "drops out for the line"
                            } else {
                                "sits at its bed under the line"
                            },
                            round1(back_at - end)
                        ));
                    } else if duck.is_some() && !out && up_at.is_some_and(|u| u > back_at + 0.02) {
                        notes.push(format!(
                            "the music stays down with the dip under the next sound and comes back up at {} s (not on the beat at {back_at} s)",
                            up_at.unwrap()
                        ));
                    } else if duck.is_some() && !out && up_at.is_some_and(|u| u < back_at - 0.02) {
                        let u = up_at.unwrap();
                        notes.push(format!(
                            "the music is back up by {u} s, {} s {} the line ends: the dip ends on the song's section cue there, not on the beat at {back_at} s",
                            round1((u - end).abs()),
                            if u >= end { "after" } else { "before" }
                        ));
                    } else if duck.is_some() {
                        if out {
                            notes.push(format!(
                                "the music {} and hits back on the downbeat at {back_at} s ({} s after the line)",
                                if music_out {
                                    "drops out for the line"
                                } else {
                                    "sits at its bed under the line"
                                },
                                round1(back_at - end)
                            ));
                        } else {
                            notes.push(format!(
                                "the music comes back up on the beat at {back_at} s"
                            ));
                        }
                    }
                } else if out {
                    notes.push(
                        "no beats measured on the music: it comes back over 0.8 s after the line"
                            .to_string(),
                    );
                }

                if duck.is_some() && !out && op.dip.is_none() && over_pair.is_some() && !is_own_sound
                {
                    notes.push(
                        "dropout:true takes the music out under the line and hits back on the next downbeat"
                            .to_string(),
                    );
                }

                chain_said = dip_chain_text(&document.scenes[scene_idx], &music_id, start, end);
                duck_receipt = duck;
            }

            // Step 6b: reconcile lift with earlier dips
            if (way == Some("lift") || untouched) && duck_receipt.is_none() {
                let (removed, stays) = remove_dips(
                    &mut document.scenes[scene_idx],
                    &music_id,
                    start,
                    end,
                    &kept_ids,
                    &op.levels,
                );
                for (at, name) in stays {
                    notes.push(format!(
                        "the dip at {}-{} s under this line stays: {name} is heard in it too",
                        at[0], at[1]
                    ));
                }
                if !removed.is_empty() {
                    let list = removed
                        .iter()
                        .map(|[a, b]| format!("{a}-{b} s"))
                        .collect::<Vec<_>>()
                        .join(", ");
                    let plural = removed.len() > 1;
                    notes.push(format!(
                        "the earlier dip{} at {list} under this line {} removed: the lift replaces {}",
                        if plural { "s" } else { "" },
                        if plural { "are" } else { "is" },
                        if plural { "them" } else { "it" }
                    ));
                }
            }
            if way == Some("lift") && ways.is_some() {
                if let (Some(m), Some((_, measured))) = (mix_info.as_mut(), over_pair.as_ref()) {
                    if let Some(ml) = m.line {
                        let scene = &document.scenes[scene_idx];
                        let music = scene.layers.iter().find(|l| l.id == music_id).unwrap();
                        let heard = media_playback_range(music, scene.duration).and_then(|r| {
                            op.levels
                                .get(&music_id)
                                .and_then(|c| heard_loudness(c, music, r, start, end, 1.0))
                        });
                        if let Some(h) = heard {
                            if h < measured.under - 0.5 {
                                let song_r = round1(h);
                                notes.push(format!(
                                    "a dip already under this stretch holds {music_name} at {song_r} LUFS ({} LU from its own {}): the line is {} LU over the song as heard",
                                    round1(song_r - measured.under),
                                    measured.under,
                                    signed_str(round1(ml - song_r))
                                ));
                                let total = round1(power_sum(&[ml, song_r]));
                                m.under = total;
                                if let Some(a) = m.around {
                                    m.change = Some(round1(total - a));
                                }
                            }
                        }
                    }
                }
            }

            if let Some(ref w) = ways {
                let w_str = way.unwrap_or(if out { "out" } else { "dip" }).to_string();
                ways_str = Some(ways_text(w, music_level));
                way_name = Some(w_str.clone());
                levels_link = Some(KeepLineLevelsLink {
                    ways: w.clone(),
                    level: music_level,
                    way: w_str,
                    note: way_note_idx,
                });
            }
            if op.wait.is_some() && !out {
                notes.push(
                    "wait is ignored without dropout:true (it is how long the music stays out for the next downbeat)"
                        .to_string(),
                );
            }
        }
        Ok(None) => {}
    }

    // Step 7: apply `level:<dB>` or stored `voiceShift`
    let mut level_said: Option<LevelShiftInfo> = None;
    {
        let stored_shift = if sound_info.is_none() && op.level.is_none() {
            document.scenes[scene_idx]
                .layers
                .iter()
                .find(|l| l.id == owner_id)
                .and_then(|l| l.voice_shift)
                .filter(|v| v.is_finite())
        } else {
            None
        };
        if sound_info.is_none() {
            if let Some(lvl) = op.level {
                for k in &kept {
                    if let Some(l) = document.scenes[scene_idx]
                        .layers
                        .iter_mut()
                        .find(|l| l.id == k.id)
                    {
                        l.voice_shift = if lvl == 0.0 { None } else { Some(lvl) };
                    }
                }
            }
        }
        let shift = op.level.or(stored_shift).unwrap_or(0.0);
        if shift != 0.0 {
            if sound_info.is_some() {
                notes.push(format!(
                    "level:{} is set aside: a kept sound keeps its own level",
                    op.level.unwrap_or(shift)
                ));
            } else {
                let (raw_line, before_vl, gain_staged, current_lift_cap) = {
                    let owner = document.scenes[scene_idx]
                        .layers
                        .iter()
                        .find(|l| l.id == owner_id)
                        .unwrap();
                    let raw = op.levels.get(&owner_id).and_then(|c| {
                        loudness_over(
                            c,
                            &[TimeSpan {
                                start: media_sound_time(owner, start),
                                end: media_sound_time(owner, end),
                            }],
                        )
                    });
                    (
                        raw,
                        owner
                            .voice_level
                            .filter(|v| v.is_finite())
                            .unwrap_or(VOICE_TARGET_LUFS),
                        owner.voice_lift.is_some_and(|v| v.is_finite()),
                        lift_cap(owner),
                    )
                };
                let next_vl = round1((before_vl + shift).clamp(-60.0, 36.0));
                let lifted = round1(next_vl - before_vl);
                let needed = raw_line.map(|r| next_vl - r);
                if lifted > 0.0
                    && (next_vl > 0.0
                        || gain_staged
                        || needed.is_some_and(|n| n > current_lift_cap))
                {
                    let lift_val = needed
                        .map(|n| (n * 10.0).ceil() / 10.0 + 0.1)
                        .unwrap_or(MAX_LEVEL_DB + lifted);
                    for k in &kept {
                        if let Some(l) = document.scenes[scene_idx]
                            .layers
                            .iter_mut()
                            .find(|l| l.id == k.id)
                        {
                            l.voice_lift = Some(round1(
                                l.voice_lift
                                    .unwrap_or(0.0)
                                    .max(GAIN_STAGE_MAX_DB.min(lift_val)),
                            ));
                        }
                    }
                }
                for k in &kept {
                    if let Some(l) = document.scenes[scene_idx]
                        .layers
                        .iter_mut()
                        .find(|l| l.id == k.id)
                    {
                        let cap = if l.voice_lift.is_some_and(|v| v.is_finite()) {
                            GAIN_STAGE_MAX_DB
                        } else {
                            0.0
                        };
                        l.voice_level = Some(next_vl.clamp(-60.0, cap));
                    }
                }
                let heard = round1(next_vl + db_from_volume(owner_volume));
                let mut over_lu: Option<f64> = None;
                let mut music_out = false;
                let mut bed_lufs: Option<f64> = None;
                if let Some(ref mut m) = mix_info {
                    if let Some(ml) = m.line {
                        let bed_energy = if let Some(ref mid) = resolved_music_id {
                            if let Some(curve) = op.levels.get(mid) {
                                let pids = song_piece_ids(&document.scenes[scene_idx], mid);
                                mix_over(
                                    Some(curve),
                                    &document.scenes[scene_idx],
                                    &pids,
                                    None,
                                    start,
                                    end,
                                )
                                .map_or(0.0, |sl| 10f64.powf(sl / 10.0))
                            } else {
                                (10f64.powf(m.under / 10.0) - 10f64.powf(ml / 10.0)).max(0.0)
                            }
                        } else {
                            (10f64.powf(m.under / 10.0) - 10f64.powf(ml / 10.0)).max(0.0)
                        };
                        if bed_energy > 1e-9 {
                            let b = round1(10.0 * bed_energy.log10());
                            bed_lufs = Some(b);
                            over_lu = Some(round1(heard - b));
                        } else {
                            music_out = true;
                        }
                        let under = round1(10.0 * (10f64.powf(heard / 10.0) + bed_energy).log10());
                        m.line = Some(heard);
                        m.under = under;
                        if let Some(a) = m.around {
                            m.change = Some(round1(under - a));
                        }
                    }
                }
                let owner_lift = document.scenes[scene_idx]
                    .layers
                    .iter()
                    .find(|l| l.id == owner_id)
                    .and_then(|l| l.voice_lift);
                let over_desc = if let Some(ol) = over_lu {
                    format!(
                        ", {} LU over the song ({} LUFS under it)",
                        signed_str(ol),
                        bed_lufs.unwrap_or(0.0)
                    )
                } else if music_out {
                    ", the music out under it".to_string()
                } else {
                    " (the music is not measured under it)".to_string()
                };
                notes.push(format!(
                    "level {} dB on this line only{}: it plays at {heard} LUFS{over_desc}; stored as voiceLevel {next_vl}{}{}",
                    signed_str(lifted),
                    if stored_shift.is_some() {
                        " (kept from an earlier keep_line; level:0 clears it)"
                    } else {
                        ""
                    },
                    owner_lift
                        .map(|vl| format!(" with a {vl} dB gain stage"))
                        .unwrap_or_default(),
                    if (lifted - shift).abs() > 1e-9 {
                        format!(" (level:{shift} was held at the limit)")
                    } else {
                        String::new()
                    }
                ));
                if kept.len() > 1 {
                    notes.push("the other pieces this line plays on move by the same amount".to_string());
                }
                if other_line {
                    notes.push(
                        "another line kept on this clip shares its voiceLevel and moves with it; keep_line it again with its own level to set it apart"
                            .to_string(),
                    );
                }
                level_said = Some(LevelShiftInfo {
                    db: lifted,
                    line: heard,
                    over_lu,
                    music_out,
                    voice_level: next_vl,
                    kept: stored_shift.is_some(),
                    peak_cap: None,
                });
            }
        }
    }

    // Step 8: evenLine (loud/quiet word leveling within the line)
    let mut even_info: Option<KeepLineEvenInfo> = None;
    if sound_info.is_none() && op.even != Some(false) {
        if let Some(curve) = op.levels.get(&owner_id) {
            let forced = op.even == Some(true);
            let in_piece: Vec<&WordWithProb> = said
                .iter()
                .filter(|w| {
                    w.start >= owner_play.start - 0.001
                        && w.end <= owner_play.end + 0.001
                        && w.end > w.start
                })
                .collect();
            if in_piece.len() >= 3 {
                let owner_layer = document.scenes[scene_idx]
                    .layers
                    .iter_mut()
                    .find(|l| l.id == owner_id)
                    .unwrap();
                let shift = in_piece[0].start - media_sound_time(owner_layer, in_piece[0].start);
                let word_spans: Vec<TimeSpan> = in_piece
                    .iter()
                    .map(|w| TimeSpan {
                        start: media_sound_time(owner_layer, w.start),
                        end: media_sound_time(owner_layer, w.end),
                    })
                    .collect();
                if let Some(evening) = line_evening(curve, &word_spans, LINE_EVEN_LU) {
                    if !forced && !leveled_voice(owner_layer) {
                        if !evening.places.is_empty() {
                            let bed_count = evening.places.len();
                            let vl_note = match owner_layer.voice_level {
                                Some(vl) if vl.is_finite() => {
                                    format!("a bed; the export levels the line to its voiceLevel {vl}")
                                }
                                _ => "a bed the export does not level".to_string(),
                            };
                            notes.push(format!(
                                "not evened: {layer_name} plays at volume {owner_volume}, under {BED_VOLUME}, {vl_note}; its words spread {} LU (measured) and {bed_count} {} over {LINE_EVEN_LU} LU off its median word; even:true evens them",
                                evening.spread,
                                if bed_count == 1 { "place is" } else { "places are" }
                            ));
                        }
                        even_info = Some(KeepLineEvenInfo {
                            median: evening.median,
                            spread: evening.spread,
                            places: Vec::new(),
                        });
                    } else {
                        let owner_ranges = kept_ranges(owner_layer);
                        let opens = owner_ranges.iter().any(|r| (r.start - start).abs() < 0.002);
                        let closes = owner_ranges.iter().any(|r| (r.end - end).abs() < 0.002)
                            && end + DOWN_PAD < scene_duration - 0.002;
                        let mut places = Vec::new();
                        for place in &evening.places {
                            let from = round3(place.start + shift);
                            let to = round3(place.end + shift);
                            let level = round3(owner_volume * 10f64.powf(place.db / 20.0));
                            if opens && from - EVEN_RAMP / 2.0 <= start + 0.001 {
                                owner_layer.animations.push(make_volume_anim(
                                    LINE_LEVEL_NAME,
                                    (start - UP_PAD).max(0.0) + 0.001,
                                    (start - ((start - UP_PAD).max(0.0) + 0.001)).max(SHORTEST),
                                    "smooth",
                                    0.0,
                                    level,
                                ));
                            } else {
                                owner_layer.animations.push(make_volume_anim(
                                    LINE_LEVEL_NAME,
                                    from - EVEN_RAMP / 2.0,
                                    EVEN_RAMP,
                                    "smooth",
                                    owner_volume,
                                    level,
                                ));
                            }
                            if closes && to + EVEN_RAMP / 2.0 >= end - 0.001 {
                                owner_layer.animations.push(make_volume_anim(
                                    LINE_LEVEL_NAME,
                                    end + 0.001,
                                    (DOWN_PAD - 0.001).max(SHORTEST),
                                    "smooth",
                                    level,
                                    0.0,
                                ));
                            } else if to + EVEN_RAMP / 2.0 < end - 0.001 || !closes {
                                owner_layer.animations.push(make_volume_anim(
                                    LINE_LEVEL_NAME,
                                    to - EVEN_RAMP / 2.0,
                                    EVEN_RAMP,
                                    "smooth",
                                    level,
                                    owner_volume,
                                ));
                            }
                            places.push([from, to, place.db]);
                        }
                        let lifted = owner_layer.voice_lift.is_some_and(|v| v.is_finite());
                        if !places.is_empty() {
                            if let Some(vl) = owner_layer.voice_level.filter(|v| v.is_finite()) {
                                let cap = if lifted { GAIN_STAGE_MAX_DB } else { 0.0 };
                                owner_layer.voice_level =
                                    Some(round1((vl - evening.shift).clamp(-60.0, cap)));
                            }
                            if lifted && evening.shift < 0.0 {
                                if let Some(vlift) = owner_layer.voice_lift {
                                    owner_layer.voice_lift =
                                        Some(round1((vlift - evening.shift).min(60.0)));
                                }
                            }
                            let shown = places
                                .iter()
                                .take(3)
                                .map(|&[f, t, d]| {
                                    format!(
                                        "{}-{} s {} dB",
                                        round2(f),
                                        round2(t),
                                        signed_str(d)
                                    )
                                })
                                .collect::<Vec<_>>()
                                .join(", ");
                            let extra = if places.len() > 3 {
                                format!(", +{} more", places.len() - 3)
                            } else {
                                String::new()
                            };
                            notes.push(format!(
                                "evened {} {} toward the line's median word ({} LUFS; its words spread {} LU, measured; a word over {LINE_EVEN_LU} LU off it comes back to {LINE_EVEN_LU}, a guess): {shown}{extra}; even:false keeps them as said",
                                places.len(),
                                if places.len() == 1 { "place" } else { "places" },
                                evening.median,
                                evening.spread
                            ));
                        }
                        even_info = Some(KeepLineEvenInfo {
                            median: evening.median,
                            spread: evening.spread,
                            places,
                        });
                    }
                }
            }
        }
    }

    // Step 9: build receipt
    let scene = &document.scenes[scene_idx];
    let owner = scene.layers.iter().find(|l| l.id == owner_id).unwrap();
    let vl_before = levels_before.get(&owner_id).copied().flatten();
    let vl_after = owner.voice_level.filter(|v| v.is_finite());
    let mut others_moved: BTreeMap<String, [Option<f64>; 2]> = BTreeMap::new();
    for l in &scene.layers {
        if kept_ids.contains(&l.id) {
            continue;
        }
        if let Some(&b) = levels_before.get(&l.id) {
            let a = l.voice_level.filter(|v| v.is_finite());
            if b != a {
                others_moved.insert(l.name.clone(), [b, a]);
            }
        }
    }
    let voice_level = if vl_before.is_some() || vl_after.is_some() || !others_moved.is_empty() {
        Some(VoiceLevelChange {
            before: vl_before,
            after: vl_after,
            others: others_moved,
        })
    } else {
        None
    };

    let clip_sound = if sound_info.is_none() {
        op.levels.get(&owner_id).and_then(|c| {
            let span = [TimeSpan {
                start: media_sound_time(owner, start),
                end: media_sound_time(owner, end),
            }];
            let ol = loudness_over(c, &span)?;
            let of = noise_under(c, &span)?;
            Some(ClipSoundInfo {
                line: round1(ol),
                floor: of,
                under: round1(ol - of),
                share: (100.0 * 10f64.powf((of - ol) / 10.0)).round() as i64,
            })
        })
    } else {
        None
    };

    let line_text = op.text.clone().or_else(|| {
        if said.is_empty() {
            None
        } else {
            Some(
                said.iter()
                    .map(|w| w.text.as_str())
                    .collect::<Vec<_>>()
                    .join(" "),
            )
        }
    });
    let file_from = round3(media_sound_time(owner, start.max(owner_play.start)));
    let file_to = round3(media_sound_time(owner, end.min(owner_play.end)));

    let subtitle_info = if let Some(ref sub) = subtitle_report {
        KeepLineSubtitleInfo::Added {
            name: sub.name.clone(),
            pages: sub.pages,
            look: sub
                .look
                .clone()
                .unwrap_or_else(|| op.look.clone().unwrap_or_else(|| "subtitle".to_string())),
            at: [sub.first, sub.last],
        }
    } else if let Some(ref st) = standing_name {
        KeepLineSubtitleInfo::Kept {
            name: st.clone(),
            kept: true,
        }
    } else {
        KeepLineSubtitleInfo::State(
            if op.subtitle == Some(false) {
                "off"
            } else {
                "none"
            }
            .to_string(),
        )
    };

    let duck_info = duck_receipt.as_ref().map(|d| KeepLineDuckInfo {
        layer: d.layer.clone(),
        to: d.to,
        summary: d.summary.clone(),
    });
    let song_factor = resolved_music_id
        .as_deref()
        .and_then(|mid| song_under_factor(scene, mid, &owner_id, start, end, op.dip));

    let label_part = if let Some(ref s) = sound_info {
        format!("{} ({} dB) ", s.label.replace('_', " "), s.db)
    } else if let Some(ref t) = line_text {
        let preview = if t.chars().count() > 60 {
            format!("{}...", t.chars().take(60).collect::<String>())
        } else {
            t.clone()
        };
        format!("\"{preview}\" ")
    } else {
        String::new()
    };
    let sub_part = if let Some(ref sub) = subtitle_report {
        format!("subtitle {}", sub.name)
    } else if let Some(ref st) = standing_name {
        format!("subtitle {st} kept as it was")
    } else {
        "no subtitle".to_string()
    };
    let duck_part = duck_info
        .as_ref()
        .map_or_else(|| "no music dip".to_string(), |d| d.summary.clone());
    let mix_part = mix_info
        .as_ref()
        .map(|m| {
            format!(
                "; mix under the {} {} vs {} LUFS in the 2 s around ({} LU)",
                if sound_info.is_some() { "sound" } else { "line" },
                m.under,
                m.around.map_or_else(|| "null".to_string(), |a| format!("{a}")),
                m.change.map_or_else(|| "+0".to_string(), signed_str)
            )
        })
        .unwrap_or_default();

    let summary = format!(
        "kept {label_part}of {layer_name} at {start}-{end} s (file {file_from}-{file_to} s), the rest of its sound silenced; {sub_part}; {duck_part}{mix_part}"
    );

    Ok(KeepLineReceipt {
        layer: layer_name,
        line: line_text,
        scene: [start, end],
        file: [file_from, file_to],
        volume: owner_volume,
        heard: differs.then_some(heard_text),
        sound: sound_info,
        kept: owner_kept_count,
        subtitle: subtitle_info,
        duck: duck_info,
        mix: mix_info,
        gain: gain_said,
        level: level_said,
        voice_level,
        clip_sound,
        cut: cut_said,
        ways: ways_str,
        way: way_name,
        bed: bed_said,
        dips: chain_said,
        drop: drop_said,
        even: even_info,
        song: song_factor,
        summary,
        notes,
        levels_link,
    })
}

/// Update a `KeepLineReceipt` in place after the peak cap lowers the kept line by `delta_db` (< 0)
/// (`engine/keepLineMix.js lowerKeptLine`). Returns `true` if any field was updated.
pub fn lower_kept_line(receipt: &mut KeepLineReceipt, delta_db: f64) -> bool {
    if !(delta_db < 0.0) {
        return false;
    }
    let mut changed = false;

    if let Some(ref mut m) = receipt.mix {
        if let Some(old_line) = m.line {
            let bed_energy =
                (10f64.powf(m.under / 10.0) - 10f64.powf(old_line / 10.0)).max(0.0);
            let new_line = round1(old_line + delta_db);
            let new_under = round1(10.0 * (10f64.powf(new_line / 10.0) + bed_energy).log10());
            let new_change = m.around.map(|a| round1(new_under - a));
            let shifted = receipt
                .level
                .as_ref()
                .filter(|l| l.db != 0.0)
                .map(|l| format!("level {} dB and ", signed_str(l.db)))
                .unwrap_or_default();
            for note in &mut receipt.notes {
                if let Some(rest) = note.strip_prefix("line leveled to ") {
                    if let Some(pos) = rest.find(" LUFS") {
                        let num_str = &rest[..pos];
                        let tail = &rest[pos + " LUFS".len()..];
                        if num_str.parse::<f64>().ok() == Some(old_line) {
                            *note = format!(
                                "line leveled to {new_line} LUFS (the peak cap took {} dB){tail}",
                                round1(delta_db)
                            );
                        } else {
                            *note = format!(
                                "line leveled to {num_str} LUFS (it plays at {new_line} LUFS after {shifted}the peak cap took {} dB){tail}",
                                round1(delta_db)
                            );
                        }
                    }
                }
            }
            m.line = Some(new_line);
            m.under = new_under;
            m.change = new_change;
            if let Some(pos) = receipt.summary.find("; mix under the ") {
                let what = if receipt.sound.is_some() { "sound" } else { "line" };
                let tail = format!(
                    "; mix under the {what} {new_under} vs {} LUFS in the 2 s around ({} LU)",
                    m.around.map_or_else(|| "null".to_string(), |a| format!("{a}")),
                    new_change.map_or_else(|| "+0".to_string(), signed_str)
                );
                receipt.summary.truncate(pos);
                receipt.summary.push_str(&tail);
            }
            changed = true;
        }
    }

    if let Some(ref mut lvl) = receipt.level {
        let was_line = lvl.line;
        let was_vl = lvl.voice_level;
        let was_over = lvl.over_lu;
        lvl.line = round1(was_line + delta_db);
        lvl.voice_level = round1(was_vl + delta_db);
        lvl.peak_cap = Some(round1(delta_db));
        if let Some(wo) = was_over {
            lvl.over_lu = Some(round1(wo + delta_db));
        }
        if let Some(note) = receipt
            .notes
            .iter_mut()
            .find(|n| n.starts_with("level ") && n.contains(" dB on this line only"))
        {
            *note = note.replace(
                &format!("it plays at {was_line} LUFS"),
                &format!(
                    "it plays at {} LUFS after the peak cap took {} dB",
                    lvl.line,
                    round1(delta_db)
                ),
            );
            if let (Some(wo), Some(no)) = (was_over, lvl.over_lu) {
                *note = note.replace(
                    &format!("{} LU over the song", signed_str(wo)),
                    &format!("{} LU over the song", signed_str(no)),
                );
            }
            *note = note.replace(
                &format!("stored as voiceLevel {was_vl}"),
                &format!("stored as voiceLevel {}", lvl.voice_level),
            );
        }
        changed = true;
    }

    if let Some(ref mut vl) = receipt.voice_level {
        if let Some(after) = vl.after {
            vl.after = Some(round1(after + delta_db));
        }
    }

    if let Some(ref mut link) = receipt.levels_link {
        let shift = receipt.level.as_ref().map_or(0.0, |l| l.db);
        let adjust_headroom = |old_reach: f64, old_over: f64, new_reach: f64, old_hr: Option<f64>| {
            old_hr.map(|hr| {
                let bed = old_reach - old_over;
                let before = power_sum(&[old_reach, bed]);
                let after = power_sum(&[new_reach, bed]);
                round1(hr + before - after)
            })
        };
        let key = link.way.as_str();
        match key {
            "lift" => {
                let old = link.ways.lift.clone();
                let new_reach = round1(old.reach + shift + delta_db);
                let new_db = round1(old.db + shift + delta_db);
                let new_over = round1(old.over + shift + delta_db);
                let new_hr = adjust_headroom(old.reach, old.over, new_reach, old.headroom);
                let new_factor = round2(10f64.powf(new_db / 20.0));
                let new_short = round1((LINE_OVER_BED - new_over).max(0.0));
                if let Some(ni) = link.note {
                    if let Some(note) = receipt.notes.get_mut(ni) {
                        *note = note
                            .replace(
                                &format!("{} LUFS, {} LU over", old.reach, signed_str(old.over)),
                                &format!("{new_reach} LUFS, {} LU over", signed_str(new_over)),
                            )
                            .replace(&format!("x{} to", old.factor), &format!("x{new_factor} to"));
                        if let (Some(ohr), Some(nhr)) = (old.headroom, new_hr) {
                            *note = note.replace(
                                &format!(
                                    ", {} dB {} the song's loudest moment",
                                    ohr.abs(),
                                    if ohr >= 0.0 { "under" } else { "over" }
                                ),
                                &format!(
                                    ", {} dB {} the song's loudest moment",
                                    nhr.abs(),
                                    if nhr >= 0.0 { "under" } else { "over" }
                                ),
                            );
                        }
                    }
                }
                link.ways.lift.reach = new_reach;
                link.ways.lift.db = new_db;
                link.ways.lift.over = new_over;
                link.ways.lift.headroom = new_hr;
                link.ways.lift.factor = new_factor;
                link.ways.lift.short = new_short;
                receipt.ways = Some(ways_text(&link.ways, link.level));
                changed = true;
            }
            "dip" | "shared" => {
                if let Some(ref mut d) = link.ways.dip {
                    let old = d.clone();
                    let new_reach = round1(old.reach + shift + delta_db);
                    let new_db = round1(old.db + shift + delta_db);
                    let new_over = round1(old.over + shift + delta_db);
                    let new_hr = adjust_headroom(old.reach, old.over, new_reach, old.headroom);
                    if let Some(ni) = link.note {
                        if let Some(note) = receipt.notes.get_mut(ni) {
                            *note = note
                                .replace(
                                    &format!(
                                        "{} LUFS, {} LU over",
                                        old.reach,
                                        signed_str(old.over)
                                    ),
                                    &format!("{new_reach} LUFS, {} LU over", signed_str(new_over)),
                                )
                                .replace(
                                    &format!("the line at {} LUFS", old.reach),
                                    &format!("the line at {new_reach} LUFS"),
                                );
                        }
                    }
                    d.reach = new_reach;
                    d.db = new_db;
                    d.over = new_over;
                    d.headroom = new_hr;
                    receipt.ways = Some(ways_text(&link.ways, link.level));
                    changed = true;
                }
            }
            "out" => {
                link.ways.out.reach = round1(link.ways.out.reach + shift + delta_db);
                receipt.ways = Some(ways_text(&link.ways, link.level));
                changed = true;
            }
            _ => {}
        }
    }

    changed
}
