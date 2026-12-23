//! Speech transcript indexing, filler/repeat/pause/foreign-language detection,
//! non-destructive clip splitting (`cut_speech`), ripple scene shifting (`shift_scene`),
//! clip sound readouts, and caption word preparation.

use std::collections::{BTreeMap, HashMap, HashSet};

use kino_anim::{has_media_play, is_remapped, media_playback_range, volume_at};
use kino_schema::{Animation, CueKind, Document, Layer, LayerRole, LayerType, MediaFreeze, Scene};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::AudioPlanError;
use crate::common::{
    MUSIC_CUE_KINDS, anim_duration, cut_ripple_extra, cut_words_extra, make_volume_anim, new_id,
    round3, set_anim_id, set_anim_start, set_cut_ripple_extra, set_cut_words_extra,
    set_heard_with_extra,
};

pub const FILLERS: &[&str] = &["um", "uh", "er", "erm", "ah", "hmm", "mm", "uhm", "umm"];
const MAYBE_WORDS: &[&str] = &["like"];
pub const LONG_PAUSE: f64 = 0.6;
pub const LOW_CONFIDENCE: f64 = 0.4;
pub const JOIN_FADE: f64 = 0.012;
pub const JOIN_NAME_IN: &str = "Join in";
pub const JOIN_NAME_OUT: &str = "Join out";
pub const LINE_SURE: f64 = 0.5;
const LINE_TEXT_MOST: usize = 60;
pub const GLOSS_LABEL: &str = "gloss (machine, unverified)";
pub const SOUND_SURE: f64 = 0.5;
pub const SOUND_LISTED: f64 = 0.1;
pub const BED_SHARE: f64 = 0.8;
const BED_LEAST: usize = 3;
const VOICE_JOIN: f64 = 0.7;
const REPEAT_SURE: f64 = 0.6;

pub const MORPH_DEFAULT: f64 = 0.3;
pub const MORPH_MIN: f64 = 0.1;
pub const MORPH_MAX: f64 = 1.0;

pub const NO_SPACE_LANGUAGES: &[&str] = &["ja", "zh", "yue", "th", "lo", "my", "km", "bo"];

/// Named silence-removal pace (`natural`, `tight`, `fast`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum PausePace {
    Natural,
    Tight,
    Fast,
}

impl PausePace {
    pub fn over_and_keep(self) -> (f64, f64) {
        match self {
            Self::Natural => (0.6, 0.4),
            Self::Tight => (0.35, 0.25),
            Self::Fast => (0.2, 0.12),
        }
    }

    pub fn from_name(name: &str) -> Option<Self> {
        match name {
            "natural" => Some(Self::Natural),
            "tight" => Some(Self::Tight),
            "fast" => Some(Self::Fast),
            _ => None,
        }
    }
}

/// One word from a file transcript (in file seconds).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TranscriptWord {
    pub text: String,
    pub start: f64,
    pub end: f64,
    #[serde(default = "default_prob")]
    pub p: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut: Option<f64>,
    #[serde(default)]
    pub unclear: bool,
}

fn default_prob() -> f64 {
    1.0
}

/// English gloss segment returned by whisper for a non-English clip.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EnglishSegment {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

/// Re-heard passage note inside a transcript.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReheardEntry {
    pub start: f64,
    pub end: f64,
    pub kept: String,
    pub p: [f64; 2],
    pub first: String,
    pub second: String,
}

/// Whole-file transcript attached to a voice or clip layer.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Transcript {
    #[serde(default)]
    pub words: Vec<TranscriptWord>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tail: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub duration: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language_p: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub names: Option<Vec<String>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub english: Option<Vec<EnglishSegment>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reheard: Option<Vec<ReheardEntry>>,
}

/// Lines whisper writes on wind, trains and hiss when nobody speaks.
const NOISE_LINES: &[&str] = &[
    "mhm",
    "yeah",
    "you",
    "oh",
    "hmm",
    "bye",
    "okay",
    "thank you",
    "thanks for watching",
    "thank you for watching",
];
/// A line whisper itself gives less than this on average was not said; one of [`NOISE_LINES`]
/// needs `LINE_SURE`.
const NOISE_SURE: f64 = 0.3;
/// Whisper gives the words of an invented line no length of their own: most of a line of this
/// many words or more at `NO_LENGTH` seconds each is faster than anybody speaks.
const RUSHED_LEAST: usize = 6;
const RUSHED_SHARE: f64 = 0.75;
const NO_LENGTH: f64 = 0.06;
/// No spoken word or two lasts this long.
const WORD_LONGEST: f64 = 4.0;

impl Transcript {
    /// Marks the lines whisper made up out of noise as unclear sound, by its own doubt. The words
    /// keep their place (cut words are positions in this list), and nothing takes them for speech.
    pub fn doubt_noise(&mut self) {
        let mut from = 0;
        while from < self.words.len() {
            let mut to = from + 1;
            while to < self.words.len()
                && self.words[to - 1].unclear == self.words[to].unclear
                && !ends_line(&self.words[to - 1].text)
                && self.words[to].start - self.words[to - 1].end < LONG_PAUSE
            {
                to += 1;
            }
            let line = &mut self.words[from..to];
            if made_of_noise(line) {
                line.iter_mut().for_each(|word| word.unclear = true);
            }
            from = to;
        }
    }

    /// The words somebody says: no unclear sound and no sound notes such as `[wind howling]`.
    pub fn said(&self) -> impl Iterator<Item = &TranscriptWord> {
        let mut noted = false;
        self.words.iter().filter(move |word| {
            let text = word.text.as_str();
            let opened = text.rfind(['[', '(']);
            let closed = text.rfind([']', ')']);
            let note = noted || is_tag_word(text);
            noted = match (opened, closed) {
                (Some(open), Some(close)) => open > close,
                (Some(_), None) => true,
                (None, Some(_)) => false,
                (None, None) => noted && !word.unclear,
            };
            !note && !word.unclear && text.chars().any(char::is_alphanumeric)
        })
    }

    /// Whether anybody speaks here.
    pub fn has_speech(&self) -> bool {
        self.said().next().is_some()
    }
}

/// Whether one line of a transcript is noise whisper put words to.
fn made_of_noise(line: &[TranscriptWord]) -> bool {
    if line.is_empty() || line[0].unclear || line.iter().any(|word| is_tag_word(&word.text)) {
        return false;
    }
    let count = line.len() as f64;
    let sure = line.iter().map(|word| word.p).sum::<f64>() / count;
    let words: Vec<String> = line.iter().map(|word| plain_word(&word.text)).collect();
    let least = if NOISE_LINES.contains(&words.join(" ").as_str()) {
        LINE_SURE
    } else {
        NOISE_SURE
    };
    let rushed = line
        .iter()
        .filter(|word| word.end - word.start <= NO_LENGTH)
        .count() as f64;
    let seconds = line[line.len() - 1].end - line[0].start;
    sure < least
        || (line.len() >= RUSHED_LEAST && rushed / count >= RUSHED_SHARE)
        || (line.len() <= 2 && seconds / count > WORD_LONGEST)
}

/// A played word mapped onto the scene clock (or file clock for `file_words`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechWord {
    pub index: usize,
    pub text: String,
    pub start: f64,
    pub end: f64,
    pub cut: f64,
    pub p: f64,
    #[serde(default)]
    pub unclear: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub piece_id: Option<String>,
}

/// Long pause flag before a word.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PauseFlag {
    pub before: usize,
    pub seconds: f64,
}

/// Slip flags detected in played words.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SpeechFlags {
    pub repeat: Vec<Vec<usize>>,
    pub filler: Vec<Vec<usize>>,
    pub maybe: Vec<Vec<usize>>,
    pub low: Vec<Vec<usize>>,
    pub unclear: Vec<Vec<usize>>,
    pub pause: Vec<PauseFlag>,
}

/// Simple `[start, end]` span in seconds.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct TimeSpan {
    pub start: f64,
    pub end: f64,
}

/// One readable spoken line from a clip (`read_clip_sound`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipLine {
    pub text: String,
    pub start: f64,
    pub end: f64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub english: Option<String>,
}

/// Sound summary extracted from a clip's transcript (`read_clip_sound`).
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ClipSoundSummary {
    pub lines: Vec<ClipLine>,
    pub voice: Vec<TimeSpan>,
    pub other_language: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub p: Option<f64>,
}

/// One 1-second classification window from the macOS sound classifier.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundWindow {
    pub t: f64,
    #[serde(default = "default_window_dur")]
    pub d: f64,
    #[serde(default)]
    pub top: Vec<(String, f64)>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub db: Option<f64>,
}

fn default_window_dur() -> f64 {
    1.0
}

/// Joined sound event from classifier windows.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundEvent {
    pub label: String,
    pub start: f64,
    pub end: f64,
    pub sure: f64,
    pub db: f64,
}

/// Output of `sound_events`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundEventsResult {
    pub events: Vec<SoundEvent>,
    pub bed: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub maybe: Option<SoundEvent>,
}

/// Grouped sound moment (loudest first).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SoundMoment {
    pub name: String,
    pub labels: Vec<String>,
    pub start: f64,
    pub end: f64,
    pub db: f64,
}

/// One word formatted for captions (`add_captions`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptionWord {
    pub text: String,
    pub start: f64,
    pub end: f64,
}

/// Result of `caption_words_from_speech`.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CaptionWordsResult {
    pub words: Vec<CaptionWord>,
    pub fixed: usize,
    pub left: usize,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unused: Vec<String>,
}

/// Pause shortening option for `cut_speech`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum PauseSetting {
    Pace(PausePace),
    Seconds(f64),
}

/// Restore specification for `cut_speech`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum RestoreSpec {
    All,
    Indices(Vec<usize>),
}

/// Morph cut specification for `cut_speech`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum MorphSetting {
    Off,
    Seconds(f64),
}

/// Scene-time span `{from, to}` for `cut_speech`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct CutSpan {
    pub from: f64,
    pub to: f64,
}

/// Parameters for `cut_speech`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CutSpeechOp {
    pub scene_id: String,
    pub layer_id: String,
    #[serde(default)]
    pub words: Option<Vec<usize>>,
    #[serde(default)]
    pub spans: Option<Vec<CutSpan>>,
    #[serde(default)]
    pub pauses: Option<PauseSetting>,
    #[serde(default)]
    pub restore: Option<RestoreSpec>,
    #[serde(default)]
    pub ripple: Option<bool>,
    #[serde(default)]
    pub morph: Option<MorphSetting>,
    pub transcript: Transcript,
}

/// Receipt returned by `apply_cut_speech` / `plan_cut_speech`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CutSpeechReceipt {
    pub layer: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub restored: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub words: Option<usize>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pauses: Option<usize>,
    pub pieces: usize,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scene: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub morph: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub captions: Option<String>,
}

/// Receipt returned by `shift_scene` / `shift_scene_ranges`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ShiftSceneReceipt {
    pub shift: String,
    pub scene: String,
    pub moved: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub beats: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub playing: Option<String>,
}

// ---------------------------------------------------------------- Text helpers

fn fail(op_type: &str, message: impl AsRef<str>) -> AudioPlanError {
    AudioPlanError::Plan(format!("{op_type}: {}", message.as_ref()))
}

/// Lowercase letters, numbers, and ASCII apostrophe only.
pub fn plain_word(text: &str) -> String {
    text.chars()
        .flat_map(|c| c.to_lowercase())
        .filter(|c| c.is_alphanumeric() || *c == '\'')
        .collect()
}

pub fn is_filler(plain: &str) -> bool {
    FILLERS.contains(&plain)
}

pub fn is_maybe_word(plain: &str) -> bool {
    MAYBE_WORDS.contains(&plain)
}

/// True when `text` contains a whisper sound-tag marker (`[`, `]`, `(`, `)`, `♪`).
pub fn is_sound_tag(text: &str) -> bool {
    text.chars()
        .any(|c| matches!(c, '[' | ']' | '(' | ')' | '♪'))
}

fn is_tag_word(text: &str) -> bool {
    is_sound_tag(text) || text.starts_with('*') || text.ends_with('*')
}

/// Strip parenthesized or bracketed glued sound tags (`"see.(laughs)"` -> `"see."`).
pub fn without_glued_tag(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let chars: Vec<char> = text.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        let ch = chars[i];
        if ch == '(' || ch == '[' {
            let close = if ch == '(' { ')' } else { ']' };
            if let Some(pos) = chars[i + 1..].iter().position(|&c| c == close) {
                i += pos + 2;
                continue;
            }
        }
        out.push(ch);
        i += 1;
    }
    out.trim().to_string()
}

fn ends_line(text: &str) -> bool {
    let trimmed = text.trim_end_matches(['"', '\'', ')']);
    trimmed.ends_with(['.', '?', '!', '…'])
}

fn ends_said(text: &str, no_space: bool) -> bool {
    if ends_line(text) {
        return true;
    }
    if no_space {
        let trimmed = text.trim_end_matches(['"', '\'', ')', '」', '』']);
        return trimmed.ends_with(['。', '！', '？']);
    }
    false
}

/// Strip common audio/video file extensions from a layer name (`speechBaseName`).
pub fn speech_base_name(name: &str) -> &str {
    const EXTS: &[&str] = &[
        ".mp4", ".webm", ".mov", ".m4a", ".mp3", ".wav", ".ogg", ".aac", ".flac",
    ];
    let lower = name.to_ascii_lowercase();
    for ext in EXTS {
        if lower.ends_with(ext) && name.len() > ext.len() {
            return &name[..name.len() - ext.len()];
        }
    }
    name
}

fn is_speech_type(layer_type: LayerType) -> bool {
    matches!(layer_type, LayerType::Audio | LayerType::Video)
}

fn is_piece_of(head_base: &str, candidate_name: &str) -> bool {
    if let Some(rest) = candidate_name.strip_prefix(head_base)
        && let Some(digits) = rest.strip_prefix('-')
    {
        return !digits.is_empty() && digits.chars().all(|c| c.is_ascii_digit());
    }
    false
}

/// The pieces of the speech layer `layer` is part of, in playback order (`speechPieces`).
pub fn speech_pieces<'a>(scene: &'a Scene, layer: &'a Layer) -> Vec<&'a Layer> {
    let same: Vec<&Layer> = scene
        .layers
        .iter()
        .filter(|item| {
            is_speech_type(item.layer_type)
                && item.src == layer.src
                && item.parent_id == layer.parent_id
        })
        .collect();

    let pieces_of = |head: &Layer| -> Vec<&Layer> {
        let base = speech_base_name(&head.name);
        same.iter()
            .copied()
            .filter(|item| item.id == head.id || is_piece_of(base, &item.name))
            .collect()
    };

    let mut candidates: Vec<(&Layer, Vec<&Layer>)> = same
        .iter()
        .copied()
        .map(|item| (item, pieces_of(item)))
        .filter(|(_, pieces)| pieces.iter().any(|p| p.id == layer.id))
        .collect();

    candidates.sort_by(|a, b| {
        b.1.len()
            .cmp(&a.1.len())
            .then_with(|| a.0.name.len().cmp(&b.0.name.len()))
    });

    let head = candidates.first().map(|(h, _)| *h).unwrap_or(layer);
    let mut pieces = pieces_of(head);
    pieces.sort_by(|a, b| {
        a.media_start.total_cmp(&b.media_start).then_with(|| {
            match (a.id == head.id, b.id == head.id) {
                (true, false) => std::cmp::Ordering::Less,
                (false, true) => std::cmp::Ordering::Greater,
                _ => std::cmp::Ordering::Equal,
            }
        })
    });
    pieces
}

/// Validate a speech layer and return its pieces (`checkSpeechLayer`).
pub fn check_speech_layer<'a>(
    scene: &'a Scene,
    layer: Option<&'a Layer>,
    op_type: &str,
) -> Result<Vec<&'a Layer>, AudioPlanError> {
    let layer = layer.ok_or_else(|| fail(op_type, "the layer was not found in this scene."))?;
    if !is_speech_type(layer.layer_type) || layer.src.is_empty() {
        return Err(fail(
            op_type,
            format!(
                "\"{}\" is a {} layer; give the audio or video layer with the voice.",
                layer.name,
                layer.layer_type.as_str()
            ),
        ));
    }
    let pieces = speech_pieces(scene, layer);
    if let Some(remapped) = pieces.iter().find(|piece| is_remapped(piece)) {
        return Err(fail(
            op_type,
            format!(
                "\"{}\" plays at a speed, backwards or at its own frame rate; speech works on a voice at speed 1, so set mediaSpeed 1 (and no Speed animation or mediaReverse) first.",
                remapped.name
            ),
        ));
    }
    Ok(pieces)
}

/// Validate that a transcript is present (`checkTranscript`).
pub fn check_transcript<'a>(
    transcript: Option<&'a Transcript>,
    op_type: &str,
) -> Result<&'a Transcript, AudioPlanError> {
    transcript.ok_or_else(|| {
        fail(
            op_type,
            "the voice has not been transcribed; send it through the agent service (edit), which transcribes it first.",
        )
    })
}

fn word_entry(
    word: &TranscriptWord,
    index: usize,
    start: f64,
    end: f64,
    cut: f64,
    piece_id: Option<String>,
) -> SpeechWord {
    SpeechWord {
        index,
        text: word.text.clone(),
        start: round3(start),
        end: round3(end.max(start)),
        cut: round3(cut),
        p: word.p,
        unclear: word.unclear,
        piece_id,
    }
}

/// Words the scene plays from `pieces`, earliest first (`speechWords`).
pub fn speech_words(scene: &Scene, pieces: &[&Layer], transcript: &Transcript) -> Vec<SpeechWord> {
    let ranges: Vec<(&Layer, kino_anim::MediaPlaybackRange)> = pieces
        .iter()
        .filter_map(|&piece| media_playback_range(piece, scene.duration).map(|r| (piece, r)))
        .collect();
    let mut words = Vec::new();
    for (index, word) in transcript.words.iter().enumerate() {
        for &(piece, range) in &ranges {
            let file_end = range.offset + range.duration;
            if word.start < range.offset - 1e-6 || word.start >= file_end - 1e-6 {
                continue;
            }
            let at = |time: f64| range.start + (time.clamp(range.offset, file_end) - range.offset);
            words.push(word_entry(
                word,
                index,
                at(word.start),
                at(word.end.max(word.start)),
                at(word.cut.unwrap_or(word.start)),
                Some(piece.id.clone()),
            ));
        }
    }
    words.sort_by(|a, b| {
        a.start
            .total_cmp(&b.start)
            .then_with(|| a.index.cmp(&b.index))
    });
    words
}

/// Every word of the file in file seconds (`fileWords`).
pub fn file_words(transcript: &Transcript, piece_id: Option<String>) -> Vec<SpeechWord> {
    transcript
        .words
        .iter()
        .enumerate()
        .map(|(index, word)| {
            word_entry(
                word,
                index,
                word.start,
                word.end,
                word.cut.unwrap_or(word.start),
                piece_id.clone(),
            )
        })
        .collect()
}

/// Detect slips (repeats, fillers, maybe words, low confidence, unclear sound, long pauses).
pub fn speech_flags(words: &[SpeechWord]) -> SpeechFlags {
    let mut flags = SpeechFlags::default();
    let mut spoken: Vec<(String, usize)> = Vec::new();

    for (pos, word) in words.iter().enumerate() {
        let plain = plain_word(&word.text);
        if word.unclear {
            flags.unclear.push(vec![word.index]);
        } else if is_filler(&plain) {
            flags.filler.push(vec![word.index]);
        } else {
            if is_maybe_word(&plain) {
                flags.maybe.push(vec![word.index]);
            }
            if plain == "you"
                && let Some(next) = words.get(pos + 1)
                && plain_word(&next.text) == "know"
            {
                flags.maybe.push(vec![word.index, next.index]);
            }
            if !is_maybe_word(&plain) && word.p < LOW_CONFIDENCE {
                flags.low.push(vec![word.index]);
            }
            spoken.push((plain, word.index));
        }
        if pos > 0 {
            let gap = word.start - words[pos - 1].end;
            if gap >= LONG_PAUSE {
                flags.pause.push(PauseFlag {
                    before: word.index,
                    seconds: round3(gap),
                });
            }
        }
    }

    let mut at = 0;
    while at < spoken.len() {
        let mut found = 0usize;
        for size in (1..=3).rev() {
            if at + 2 * size > spoken.len() {
                continue;
            }
            let first: Vec<&str> = spoken[at..at + size].iter().map(|s| s.0.as_str()).collect();
            let second: Vec<&str> = spoken[at + size..at + 2 * size]
                .iter()
                .map(|s| s.0.as_str())
                .collect();
            if first.iter().any(|s| !s.is_empty()) && first == second {
                found = size;
                break;
            }
        }
        if found > 0 {
            flags
                .repeat
                .push(spoken[at..at + found].iter().map(|s| s.1).collect());
            at += found;
        } else {
            at += 1;
        }
    }

    flags
}

fn span_label(indices: &[usize]) -> String {
    if indices.len() == 1 {
        format!("{}", indices[0])
    } else if let (Some(first), Some(last)) = (indices.first(), indices.last()) {
        format!("{first}-{last}")
    } else {
        String::new()
    }
}

fn flag_list_indices(
    name: &str,
    entries: &[Vec<usize>],
    text_of: &HashMap<usize, &str>,
    max: usize,
) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let shown: Vec<String> = entries
        .iter()
        .take(max)
        .map(|entry| {
            let joined: Vec<&str> = entry
                .iter()
                .map(|idx| text_of.get(idx).copied().unwrap_or(""))
                .collect();
            format!("{} \"{}\"", span_label(entry), joined.join(" "))
        })
        .collect();
    let more = if entries.len() > max {
        format!(" +{} more", entries.len() - max)
    } else {
        String::new()
    };
    Some(format!("{name} {}{more}", shown.join(", ")))
}

fn flag_list_pauses(entries: &[PauseFlag], max: usize) -> Option<String> {
    if entries.is_empty() {
        return None;
    }
    let shown: Vec<String> = entries
        .iter()
        .take(max)
        .map(|e| format!("{} ({}s)", e.before, e.seconds))
        .collect();
    let more = if entries.len() > max {
        format!(" +{} more", entries.len() - max)
    } else {
        String::new()
    };
    Some(format!("pause {}{more}", shown.join(", ")))
}

/// Options for `speech_text` (inspect output for a speech layer).
#[derive(Debug, Clone)]
pub struct SpeechTextOptions<'a> {
    pub layer_name: &'a str,
    pub words: &'a [SpeechWord],
    pub transcript: &'a Transcript,
    pub from: Option<f64>,
    pub budget: usize,
    pub how: &'a str,
    pub voice: &'a str,
    pub pieces: &'a [String],
    pub cut: &'a [usize],
    pub pinned: Option<&'a [String]>,
    pub file: bool,
}

/// Render the speech inspect readout.
pub fn speech_text(opts: &SpeechTextOptions<'_>) -> String {
    let text_of: HashMap<usize, &str> = opts
        .words
        .iter()
        .map(|w| (w.index, w.text.as_str()))
        .collect();
    let flags = speech_flags(opts.words);
    let mut lines = Vec::new();
    let first = opts.words.first();
    let last = opts.words.last();
    let model_name = opts.transcript.model.as_deref().unwrap_or("whisper");
    let how_part = if opts.how.is_empty() {
        String::new()
    } else {
        format!(", {}", opts.how)
    };
    let range_part = match (first, last) {
        (Some(f), Some(l)) => format!(
            ", {}-{}s {}",
            f.start,
            l.end,
            if opts.file {
                "in the file"
            } else {
                "on the scene"
            }
        ),
        _ => String::new(),
    };
    lines.push(format!(
        "speech \"{}\": {} word{}{range_part} ({model_name}{how_part})",
        opts.layer_name,
        opts.words.len(),
        if opts.words.len() == 1 { "" } else { "s" }
    ));

    if !opts.file {
        let played_set: HashSet<usize> = opts.words.iter().map(|w| w.index).collect();
        let unplayed = opts.transcript.words.len().saturating_sub(played_set.len());
        if unplayed > 0 && opts.pieces.len() <= 1 {
            lines.push(format!(
                "{unplayed} more word{} in the file this scene does not play: inspect {{targets:[\"speech:{}[file]\"]}} lists them all in file seconds",
                if unplayed == 1 { "" } else { "s" },
                opts.layer_name
            ));
        }
    }

    if let Some(names) = &opts.transcript.names
        && !names.is_empty()
    {
        lines.push(format!(
            "heard with the project's names: {}",
            names.join(", ")
        ));
    }
    if let Some(pinned) = opts.pinned {
        let joined = if pinned.is_empty() {
            "nothing".to_string()
        } else {
            pinned.join(", ")
        };
        lines.push(format!(
            "kept on the transcript its cuts were made on (the brief now names {joined}); to hear it with those: cut_speech {{layer:\"{}\", restore:\"all\"}}, then inspect and cut again",
            opts.voice
        ));
    }
    if let Some(reheard) = &opts.transcript.reheard {
        for entry in reheard.iter().take(8) {
            lines.push(format!(
                "re-heard {}-{}s of the file alone, kept the {} reading (confidence {} vs {}): \"{}\" | \"{}\"",
                entry.start, entry.end, entry.kept, entry.p[0], entry.p[1], entry.first, entry.second
            ));
        }
    }
    if opts.pieces.len() > 1 {
        if opts.layer_name == opts.voice {
            let names: Vec<String> = opts.pieces.iter().map(|n| format!("\"{n}\"")).collect();
            lines.push(format!(
                "pieces (cut_speech): {}; this lists the whole voice, speech:<piece> one piece",
                names.join(", ")
            ));
        } else {
            let pos = opts
                .pieces
                .iter()
                .position(|n| n == opts.layer_name)
                .map(|i| i + 1)
                .unwrap_or(1);
            lines.push(format!(
                "piece {pos} of {} of \"{}\": only its words; speech:{} lists the whole voice",
                opts.pieces.len(),
                opts.voice,
                opts.voice
            ));
        }
    }

    if !opts.cut.is_empty() {
        let mut runs: Vec<Vec<usize>> = Vec::new();
        for &idx in opts.cut {
            if let Some(last_run) = runs.last_mut()
                && last_run.last().copied() == Some(idx.saturating_sub(1))
                && idx > 0
            {
                last_run.push(idx);
                continue;
            }
            runs.push(vec![idx]);
        }
        let all_text: HashMap<usize, &str> = opts
            .transcript
            .words
            .iter()
            .enumerate()
            .map(|(i, w)| (i, w.text.as_str()))
            .collect();
        if let Some(listed) = flag_list_indices("cut", &runs, &all_text, 25) {
            lines.push(format!(
                "{listed}; put back: cut_speech {{layer:\"{}\", restore:[indices]}} or restore:\"all\" (words and pauses)",
                opts.voice
            ));
        }
    } else if opts.pieces.len() > 1 {
        lines.push(format!(
            "cut: pauses only; put back: cut_speech {{layer:\"{}\", restore:\"all\"}}",
            opts.voice
        ));
    }

    if opts.words.is_empty() {
        lines.push(
            if !opts.transcript.words.is_empty() {
                "No transcribed word plays in this scene: the layer's Play range is outside them."
            } else {
                "No words were heard in the file."
            }
            .to_string(),
        );
        return lines.join("\n");
    }

    let flag_parts: Vec<String> = [
        flag_list_indices("repeat", &flags.repeat, &text_of, 25),
        flag_list_indices("filler", &flags.filler, &text_of, 25),
        flag_list_indices("maybe", &flags.maybe, &text_of, 25),
        flag_list_indices("unclear", &flags.unclear, &text_of, 25),
        flag_list_indices("low", &flags.low, &text_of, 25),
        flag_list_pauses(&flags.pause, 25),
    ]
    .into_iter()
    .flatten()
    .collect();
    if flag_parts.is_empty() {
        lines.push("flags: none (no repeats, fillers, unclear sound or long pauses)".to_string());
    } else {
        lines.push(format!("flags (word index): {}", flag_parts.join(" · ")));
    }
    lines.push(format!(
        "cut: edit cut_speech {{layer:\"{}\", words:[indices]}} (pauses:\"natural\", \"tight\" or \"fast\" shortens long pauses); captions: add_captions {{speech:\"{}\", fix:{{\"heard\":\"meant\"}}}}",
        opts.voice, opts.voice
    ));
    lines.push(format!(
        "words (index:text start; ‖ marks a pause of {LONG_PAUSE} s or more, with its seconds):"
    ));

    let shown: Vec<(usize, &SpeechWord)> = opts
        .words
        .iter()
        .enumerate()
        .filter(|(_, w)| opts.from.is_none_or(|f| w.start >= f - 1e-6))
        .collect();
    let mut parts = Vec::new();
    let mut used = 0usize;
    let mut stop = shown.len();
    for (pos, &(orig_idx, word)) in shown.iter().enumerate() {
        let gap = if orig_idx > 0 {
            word.start - opts.words[orig_idx - 1].end
        } else {
            0.0
        };
        let prefix = if gap >= LONG_PAUSE {
            format!("‖{} ", round3(gap))
        } else {
            String::new()
        };
        let part = format!("{prefix}{}:{} {}", word.index, word.text, word.start);
        if used + part.len() > opts.budget && !parts.is_empty() {
            stop = pos;
            break;
        }
        used += part.len() + 1;
        parts.push(part);
    }

    let mut line = String::new();
    for part in parts {
        if !line.is_empty() && line.len() + part.len() + 1 > 100 {
            lines.push(std::mem::take(&mut line));
        }
        if line.is_empty() {
            line = part;
        } else {
            line.push(' ');
            line.push_str(&part);
        }
    }
    if !line.is_empty() {
        lines.push(line);
    }
    if stop < shown.len() {
        let next_start = shown[stop].1.start;
        lines.push(format!(
            "{} more from {next_start}s: inspect {{targets:[\"speech:{}[{}from={next_start}]\"]}}",
            shown.len() - stop,
            opts.layer_name,
            if opts.file { "file," } else { "" }
        ));
    }
    lines.join("\n")
}

// ---------------------------------------------------------------- Clip sound & voice tag detection

fn is_voice_tag(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    let tokens: Vec<&str> = lower
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|t| !t.is_empty())
        .collect();
    let is_music = tokens.iter().any(|t| {
        t.starts_with("music")
            || t.starts_with("song")
            || t.starts_with("melody")
            || t.starts_with("instrumental")
    });
    if is_music {
        return false;
    }
    tokens.iter().any(|&tok| {
        tok.starts_with("speak")
            || tok == "sing"
            || tok == "sings"
            || tok.starts_with("singing")
            || tok == "sung"
            || tok.starts_with("talk")
            || tok.starts_with("language")
            || tok.starts_with("chant")
            || tok.starts_with("laugh")
            || tok.starts_with("giggl")
            || tok.starts_with("chuckl")
            || tok.starts_with("sob")
            || matches!(tok, "cry" | "cries" | "cried" | "crying")
            || tok.starts_with("scream")
            || tok.starts_with("shout")
            || tok.starts_with("yell")
            || tok.starts_with("gasp")
            || tok.starts_with("scoff")
            || tok.starts_with("sigh")
            || tok.starts_with("groan")
            || tok.starts_with("grunt")
            || tok.starts_with("moan")
            || matches!(tok, "hum" | "hums" | "hummed" | "humming")
            || tok.starts_with("mumbl")
            || tok.starts_with("murmur")
            || tok.starts_with("whisper")
            || tok.starts_with("breath")
            || matches!(tok, "pant" | "pants" | "panted" | "panting")
    })
}

const NOT_A_LANGUAGE: &[&str] = &[
    "BACKGROUND",
    "DISTANCE",
    "UNISON",
    "CHORUS",
    "HARMONY",
    "THE",
    "A",
    "AN",
    "SOFTLY",
    "QUIETLY",
    "LOUDLY",
    "ALONG",
    "TO",
    "WITH",
    "INDISTINCTLY",
];

/// True when a whisper tag names a non-English language (`namesOtherLanguage`).
pub fn names_other_language(text: &str) -> bool {
    let lower = text.to_ascii_lowercase();
    if lower.contains("foreign") || lower.contains("language") {
        return true;
    }
    let has_lower = text.chars().any(|c| c.is_ascii_lowercase());
    let words: Vec<&str> = text
        .split(|c: char| !c.is_ascii_alphabetic())
        .filter(|w| !w.is_empty())
        .collect();
    for i in 0..words.len() {
        let wl = words[i].to_ascii_lowercase();
        if !(wl.starts_with("speak") || wl.starts_with("sing") || wl.starts_with("talk")) {
            continue;
        }
        let mut next_idx = i + 1;
        if let Some(&w) = words.get(next_idx)
            && w.eq_ignore_ascii_case("in")
        {
            next_idx += 1;
        }
        if let Some(&target) = words.get(next_idx) {
            if has_lower {
                let mut chars = target.chars();
                if let Some(first) = chars.next()
                    && first.is_ascii_uppercase()
                    && chars.clone().count() >= 1
                    && chars.all(|c| c.is_ascii_lowercase())
                {
                    return true;
                }
            } else if target.chars().all(|c| c.is_ascii_uppercase())
                && !NOT_A_LANGUAGE.contains(&target)
            {
                return true;
            }
        }
    }
    false
}

fn closes_tag(text: &str, opened_here: bool) -> bool {
    let trimmed = text.trim_end_matches(['.', ',', '!', '?']);
    if trimmed.ends_with(']') || trimmed.ends_with(')') {
        return true;
    }
    if trimmed.ends_with('*') {
        if opened_here && trimmed.starts_with('*') && !trimmed[1..].contains('*') {
            return false;
        }
        return true;
    }
    false
}

/// Analyze a clip's transcript into readable `lines`, unread `voice` spans, and `other_language`.
pub fn read_clip_sound(transcript: &Transcript) -> ClipSoundSummary {
    let words = &transcript.words;
    let mut in_tag = vec![false; words.len()];
    let mut tags: Vec<(String, f64, f64)> = Vec::new();
    let mut open: Option<usize> = None;

    for (i, word) in words.iter().enumerate() {
        let text = word.text.as_str();
        if word.unclear {
            open = None;
            continue;
        }
        if open.is_none() && text.starts_with(['[', '(', '*']) {
            open = Some(i);
        }
        if !closes_tag(text, open == Some(i)) {
            continue;
        }
        if open.is_none() && (text.contains('[') || text.contains('(')) {
            tags.push((text.to_string(), word.start, word.end));
            continue;
        }
        let from = match open {
            Some(idx) => idx,
            None => {
                let mut f = i;
                while f > 0
                    && !words[f - 1].unclear
                    && !closes_tag(&words[f - 1].text, false)
                    && words[f].start - words[f - 1].end < LONG_PAUSE
                {
                    f -= 1;
                }
                f
            }
        };
        for flag in in_tag.iter_mut().take(i + 1).skip(from) {
            *flag = true;
        }
        let joined: Vec<&str> = words[from..=i].iter().map(|w| w.text.as_str()).collect();
        tags.push((joined.join(" "), words[from].start, word.end));
        open = None;
    }

    let language = transcript
        .language
        .as_deref()
        .filter(|&l| !l.is_empty() && l != "en")
        .map(str::to_string);
    let no_space = language
        .as_deref()
        .is_some_and(|l| NO_SPACE_LANGUAGES.contains(&l));
    let tagged = language.is_none() && tags.iter().any(|(t, _, _)| names_other_language(t));
    let other_language = language.is_some() || tagged;

    let mut voice: Vec<TimeSpan> = tags
        .iter()
        .filter(|(t, _, _)| is_voice_tag(t))
        .map(|&(_, start, end)| TimeSpan { start, end })
        .collect();

    let said_at = |in_tag: &[bool], k: usize| -> Option<String> {
        if k >= words.len() || in_tag[k] || words[k].unclear {
            return None;
        }
        let pw = plain_word(&without_glued_tag(&words[k].text));
        if pw.is_empty() { None } else { Some(pw) }
    };
    let joins = |in_tag: &[bool], a: isize, b: isize| -> bool {
        if a < 0 || b < 0 {
            return false;
        }
        let (a, b) = (a as usize, b as usize);
        said_at(in_tag, a).is_some()
            && said_at(in_tag, b).is_some()
            && words[b].start - words[a].end < LONG_PAUSE
            && !ends_line(&words[a].text)
    };

    let mut i = 0;
    while i < words.len() {
        let mut k = i + 1;
        if let Some(base) = said_at(&in_tag, i) {
            while k < words.len()
                && said_at(&in_tag, k).as_deref() == Some(base.as_str())
                && words[k].start - words[k - 1].end < LONG_PAUSE
            {
                k += 1;
            }
            let alone = !joins(&in_tag, i as isize - 1, i as isize)
                && !joins(&in_tag, k as isize - 1, k as isize);
            let max_p = words[i..k]
                .iter()
                .map(|w| w.p)
                .fold(f64::NEG_INFINITY, f64::max);
            if k - i >= 2 && alone && max_p >= REPEAT_SURE {
                voice.push(TimeSpan {
                    start: round3(words[i].start),
                    end: round3(words[k - 1].end),
                });
                for flag in in_tag.iter_mut().take(k).skip(i) {
                    *flag = true;
                }
            }
        }
        i = k;
    }

    let mut lines: Vec<ClipLine> = Vec::new();
    let mut current: Vec<(TranscriptWord, String)> = Vec::new();
    let close_line = |current: &mut Vec<(TranscriptWord, String)>,
                      lines: &mut Vec<ClipLine>,
                      voice: &mut Vec<TimeSpan>| {
        let said = std::mem::take(current);
        let min_words = if no_space { 1 } else { 2 };
        if said.len() < min_words {
            return;
        }
        let span = TimeSpan {
            start: round3(said[0].0.start),
            end: round3(said.last().unwrap().0.end.max(said[0].0.start)),
        };
        let mean_p = said.iter().map(|(w, _)| w.p).sum::<f64>() / said.len() as f64;
        if mean_p < LINE_SURE {
            if language.is_some() {
                voice.push(span);
            }
            return;
        }
        let unique_plain: HashSet<String> = said.iter().map(|(_, t)| plain_word(t)).collect();
        if tagged || (said.len() > 1 && unique_plain.len() == 1) {
            voice.push(span);
            return;
        }
        let sep = if no_space { "" } else { " " };
        let joined: String = said
            .iter()
            .map(|(_, t)| t.as_str())
            .collect::<Vec<_>>()
            .join(sep);
        let text = truncate_with_ellipsis(&joined, LINE_TEXT_MOST);
        lines.push(ClipLine {
            text,
            start: span.start,
            end: span.end,
            english: None,
        });
    };

    for (idx, word) in words.iter().enumerate() {
        let text = without_glued_tag(&word.text);
        if in_tag[idx]
            || word.unclear
            || text.is_empty()
            || is_tag_word(&text)
            || is_filler(&plain_word(&text))
        {
            close_line(&mut current, &mut lines, &mut voice);
            continue;
        }
        if let Some((last_word, _)) = current.last()
            && word.start - last_word.end >= LONG_PAUSE
        {
            close_line(&mut current, &mut lines, &mut voice);
        }
        let end_now = ends_said(&text, no_space);
        current.push((word.clone(), text));
        if end_now {
            close_line(&mut current, &mut lines, &mut voice);
        }
    }
    close_line(&mut current, &mut lines, &mut voice);

    if language.is_some()
        && let Some(segments) = &transcript.english
    {
        let mut glosses: Vec<Vec<String>> = vec![Vec::new(); lines.len()];
        for seg in segments {
            let mut best: Option<usize> = None;
            let mut most = 0.0;
            for (idx, each) in lines.iter().enumerate() {
                let overlap = each.end.min(seg.end) - each.start.max(seg.start);
                if overlap > most {
                    most = overlap;
                    best = Some(idx);
                }
            }
            if let Some(b) = best {
                glosses[b].push(seg.text.trim().to_string());
            }
        }
        for (idx, each) in lines.iter_mut().enumerate() {
            let eng = glosses[idx].join(" ");
            if !eng.is_empty() {
                each.english = Some(truncate_with_ellipsis(&eng, LINE_TEXT_MOST));
            }
        }
    }

    let mut free: Vec<TimeSpan> = voice
        .into_iter()
        .filter(|span| {
            !lines
                .iter()
                .any(|l| span.start < l.end && span.end > l.start)
        })
        .collect();
    free.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut joined: Vec<TimeSpan> = Vec::new();
    for span in free {
        if let Some(last) = joined.last_mut()
            && span.start - last.end < VOICE_JOIN
        {
            last.end = round3(last.end.max(span.end));
            continue;
        }
        joined.push(TimeSpan {
            start: round3(span.start),
            end: round3(span.end),
        });
    }

    ClipSoundSummary {
        lines,
        voice: joined,
        other_language,
        p: if language.is_some() {
            transcript.language_p
        } else {
            None
        },
        language,
    }
}

fn truncate_with_ellipsis(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let head: String = text.chars().take(max_chars.saturating_sub(1)).collect();
    format!("{}…", head.trim_end())
}

/// Shortest lines a clip's own sound says (up to `most`, default 3).
pub fn clip_lines(transcript: &Transcript, most: usize) -> Vec<ClipLine> {
    let mut lines = read_clip_sound(transcript).lines;
    lines.sort_by(|a, b| {
        (a.end - a.start)
            .total_cmp(&(b.end - b.start))
            .then_with(|| a.start.total_cmp(&b.start))
    });
    lines.truncate(most);
    lines
}

/// Join overlapping classifier windows into sound events and detect background beds (`soundEvents`).
pub fn sound_events(windows: &[SoundWindow], sure: f64) -> SoundEventsResult {
    let mut sorted: Vec<&SoundWindow> = windows.iter().filter(|w| w.t.is_finite()).collect();
    sorted.sort_by(|a, b| a.t.total_cmp(&b.t));

    let mut counts: HashMap<&str, usize> = HashMap::new();
    for w in &sorted {
        for (label, value) in &w.top {
            if *value >= SOUND_LISTED {
                *counts.entry(label.as_str()).or_insert(0) += 1;
            }
        }
    }

    let bed: Vec<String> = if sorted.len() >= BED_LEAST {
        let mut entries: Vec<(&str, usize)> = counts
            .into_iter()
            .filter(|&(_, count)| count as f64 / sorted.len() as f64 >= BED_SHARE)
            .collect();
        entries.sort_by_key(|a| std::cmp::Reverse(a.1));
        entries.into_iter().map(|(l, _)| l.to_string()).collect()
    } else {
        Vec::new()
    };

    let mut open: HashMap<String, usize> = HashMap::new();
    let mut events: Vec<SoundEvent> = Vec::new();
    for w in &sorted {
        let end = w.t + w.d;
        let db = w.db.unwrap_or(-120.0);
        for (label, value) in &w.top {
            if !matches!(
                value.partial_cmp(&sure),
                Some(std::cmp::Ordering::Greater | std::cmp::Ordering::Equal)
            ) {
                continue;
            }
            if let Some(&idx) = open.get(label)
                && w.t <= events[idx].end + 1e-6
            {
                events[idx].end = round3(events[idx].end.max(end));
                events[idx].sure = round3(events[idx].sure.max(*value));
                events[idx].db = events[idx].db.max(db);
                continue;
            }
            let idx = events.len();
            events.push(SoundEvent {
                label: label.clone(),
                start: round3(w.t),
                end: round3(end),
                sure: round3(*value),
                db,
            });
            open.insert(label.clone(), idx);
        }
    }

    let named: HashSet<&str> = events.iter().map(|e| e.label.as_str()).collect();
    let mut maybe: Option<SoundEvent> = None;
    for w in &sorted {
        let db = w.db.unwrap_or(-120.0);
        for (label, value) in &w.top {
            if value.partial_cmp(&sure) != Some(std::cmp::Ordering::Less)
                || *value < SOUND_LISTED
                || named.contains(label.as_str())
                || bed.iter().any(|b| b == label)
                || maybe.as_ref().is_some_and(|m| *value <= m.sure)
            {
                continue;
            }
            maybe = Some(SoundEvent {
                label: label.clone(),
                start: round3(w.t),
                end: round3(w.t + w.d),
                sure: round3(*value),
                db,
            });
        }
    }

    SoundEventsResult { events, bed, maybe }
}

/// Group sound events into moments, loudest first (`soundMoments`).
pub fn sound_moments(events: &[SoundEvent]) -> Vec<SoundMoment> {
    let mut sorted = events.to_vec();
    sorted.sort_by(|a, b| b.sure.total_cmp(&a.sure));
    let mut moments: Vec<SoundMoment> = Vec::new();
    for ev in sorted {
        if let Some(home) = moments
            .iter_mut()
            .find(|m| ev.start >= m.start - 1e-6 && ev.end <= m.end + 1e-6)
        {
            if (ev.start - home.start).abs() < 1e-6 && (ev.end - home.end).abs() < 1e-6 {
                home.labels.push(ev.label);
            }
            home.db = home.db.max(ev.db);
        } else {
            moments.push(SoundMoment {
                name: String::new(),
                labels: vec![ev.label],
                start: ev.start,
                end: ev.end,
                db: ev.db,
            });
        }
    }
    moments.sort_by(|a, b| b.db.total_cmp(&a.db));
    for m in &mut moments {
        m.name = m
            .labels
            .iter()
            .take(2)
            .map(|l| l.replace('_', " "))
            .collect::<Vec<_>>()
            .join(" / ");
    }
    moments
}

/// Format clip sound events text (`clipSoundsText`).
pub fn clip_sounds_text(result: &SoundEventsResult, most: usize) -> String {
    let filtered: Vec<SoundEvent> = result
        .events
        .iter()
        .filter(|item| !result.bed.contains(&item.label))
        .cloned()
        .collect();
    let moments = sound_moments(&filtered);
    let mut parts = Vec::new();
    if !moments.is_empty() {
        let shown: Vec<String> = moments
            .iter()
            .take(most)
            .map(|m| {
                format!(
                    "{} {:.1}-{:.1} s ({} dB)",
                    m.name,
                    m.start,
                    m.end,
                    m.db.round() as i64
                )
            })
            .collect();
        parts.push(format!(
            "sounds {}{}",
            shown.join(", "),
            if moments.len() > most { ", …" } else { "" }
        ));
    }
    if let Some(m) = &result.maybe {
        parts.push(format!(
            "maybe {} ({:.2}) {:.1}-{:.1} s",
            m.label.replace('_', " "),
            m.sure,
            m.start,
            m.end
        ));
    }
    if !result.bed.is_empty() {
        let beds: Vec<String> = result
            .bed
            .iter()
            .take(2)
            .map(|l| l.replace('_', " "))
            .collect();
        parts.push(format!("bed {}", beds.join(", ")));
    }
    parts.join(" · ")
}

/// Format clip lines text (`clipLinesText`).
pub fn clip_lines_text(lines: &[ClipLine], most: usize) -> String {
    if lines.is_empty() {
        return String::new();
    }
    let shown: Vec<String> = lines
        .iter()
        .take(most)
        .map(|l| {
            format!(
                "\"{}\" {:.1}-{:.1} s",
                l.text.replace('"', "'"),
                l.start,
                l.end
            )
        })
        .collect();
    format!(
        "heard {}{}",
        shown.join(", "),
        if lines.len() > most { ", …" } else { "" }
    )
}

fn language_display_name(code: &str) -> &str {
    match code {
        "ja" => "Japanese",
        "zh" => "Chinese",
        "yue" => "Cantonese",
        "ko" => "Korean",
        "es" => "Spanish",
        "fr" => "French",
        "de" => "German",
        "it" => "Italian",
        "pt" => "Portuguese",
        "ru" => "Russian",
        "ar" => "Arabic",
        "hi" => "Hindi",
        "th" => "Thai",
        "vi" => "Vietnamese",
        _ => code,
    }
}

/// Format one clip's sound summary (`clipSoundText`).
pub fn clip_sound_text(
    lufs: Option<f64>,
    summary: &ClipSoundSummary,
    sounds: Option<&SoundEventsResult>,
    most: usize,
) -> String {
    let level = lufs
        .filter(|v| v.is_finite())
        .map(|v| format!("{v:.1} LUFS"))
        .unwrap_or_default();
    let mut parts = Vec::new();
    if !summary.lines.is_empty() {
        if let Some(lang) = summary.language.as_deref().filter(|&l| l != "en") {
            let shown: Vec<String> = summary
                .lines
                .iter()
                .take(most)
                .map(|l| {
                    let q = format!("\"{}\"", l.text.replace('"', "'"));
                    let eng = l
                        .english
                        .as_deref()
                        .map(|e| format!(" [{GLOSS_LABEL}: \"{}\"]", e.replace('"', "'")))
                        .unwrap_or_default();
                    format!("{q}{eng} {:.1}-{:.1} s", l.start, l.end)
                })
                .collect();
            let p_part = summary
                .p
                .filter(|v| v.is_finite())
                .map(|v| format!(", p {v:.2}"))
                .unwrap_or_default();
            parts.push(format!(
                "heard in {} ({lang}{p_part}): {}{}",
                language_display_name(lang),
                shown.join(", "),
                if summary.lines.len() > most {
                    ", …"
                } else {
                    ""
                }
            ));
        } else {
            parts.push(clip_lines_text(&summary.lines, most));
        }
    }
    if !summary.voice.is_empty() {
        let spans: Vec<String> = summary
            .voice
            .iter()
            .take(most)
            .map(|s| format!("{:.1}-{:.1}", s.start, s.end))
            .collect();
        parts.push(format!(
            "voice heard {}{} s, words not read",
            spans.join(", "),
            if summary.voice.len() > most {
                ", …"
            } else {
                ""
            }
        ));
    }
    if parts.is_empty() && !level.is_empty() {
        parts.push("no voice heard".to_string());
    }
    let heard = sounds.map(|s| clip_sounds_text(s, 3)).unwrap_or_default();
    let mut all = Vec::new();
    if !level.is_empty() {
        all.push(level);
    }
    all.extend(parts.into_iter().filter(|p| !p.is_empty()));
    if !heard.is_empty() {
        all.push(heard);
    }
    all.join(" · ")
}

/// Filter fillers/unclear/sound-tags and apply `fix` word/phrase replacements (`captionWordsFromSpeech`).
pub fn caption_words_from_speech(
    words: &[SpeechWord],
    fix: &BTreeMap<String, String>,
) -> Result<CaptionWordsResult, AudioPlanError> {
    struct Rule {
        heard: String,
        parts: Vec<String>,
        meant: String,
    }
    let mut rules = Vec::with_capacity(fix.len());
    for (heard, meant) in fix {
        let parts: Vec<String> = heard
            .split_whitespace()
            .map(plain_word)
            .filter(|p| !p.is_empty())
            .collect();
        if parts.is_empty() {
            return Err(fail(
                "add_captions",
                format!("fix key \"{heard}\" has no letters or digits."),
            ));
        }
        rules.push(Rule {
            heard: heard.clone(),
            parts,
            meant: meant.clone(),
        });
    }
    rules.sort_by_key(|a| std::cmp::Reverse(a.parts.len()));

    let spoken: Vec<&SpeechWord> = words
        .iter()
        .filter(|w| !w.unclear && !is_sound_tag(&w.text) && !is_filler(&plain_word(&w.text)))
        .collect();
    let left = words.len() - spoken.len();
    let mut out = Vec::new();
    let mut fixed = 0usize;
    let mut used = vec![false; rules.len()];

    let mut at = 0;
    while at < spoken.len() {
        let matched_rule = rules.iter().enumerate().find(|(_, rule)| {
            at + rule.parts.len() <= spoken.len()
                && rule
                    .parts
                    .iter()
                    .enumerate()
                    .all(|(off, part)| plain_word(&spoken[at + off].text) == *part)
        });
        let Some((rule_idx, rule)) = matched_rule else {
            out.push(CaptionWord {
                text: spoken[at].text.clone(),
                start: spoken[at].start,
                end: spoken[at].end,
            });
            at += 1;
            continue;
        };
        let run = &spoken[at..at + rule.parts.len()];
        used[rule_idx] = true;
        fixed += 1;
        if !rule.meant.is_empty() {
            let last_text = &run.last().unwrap().text;
            let trailing: String = last_text
                .chars()
                .rev()
                .take_while(|c| !c.is_alphanumeric() && *c != '\'')
                .collect::<String>()
                .chars()
                .rev()
                .collect();
            let meant_ends_punct = rule
                .meant
                .chars()
                .last()
                .is_some_and(|c| !c.is_alphanumeric() && c != '\'');
            let text = if meant_ends_punct {
                rule.meant.clone()
            } else {
                format!("{}{trailing}", rule.meant)
            };
            out.push(CaptionWord {
                text,
                start: run[0].start,
                end: run.last().unwrap().end,
            });
        }
        at += rule.parts.len();
    }

    let unused: Vec<String> = rules
        .iter()
        .enumerate()
        .filter(|&(i, _)| !used[i])
        .map(|(_, r)| r.heard.clone())
        .collect();

    Ok(CaptionWordsResult {
        words: out,
        fixed,
        left,
        unused,
    })
}

// ---------------------------------------------------------------- Speech cutting

fn merged_intervals(list: &[TimeSpan]) -> Vec<TimeSpan> {
    let mut sorted: Vec<TimeSpan> = list
        .iter()
        .copied()
        .filter(|item| item.end - item.start > 1e-6)
        .collect();
    sorted.sort_by(|a, b| a.start.total_cmp(&b.start));
    let mut out: Vec<TimeSpan> = Vec::new();
    for item in sorted {
        if let Some(last) = out.last_mut()
            && item.start <= last.end + 1e-6
        {
            last.end = last.end.max(item.end);
            continue;
        }
        out.push(item);
    }
    out
}

fn without_intervals(start: f64, end: f64, cuts: &[TimeSpan]) -> Vec<TimeSpan> {
    let mut kept = Vec::new();
    let mut from = start;
    for cut in cuts {
        if cut.end <= from || cut.start >= end {
            continue;
        }
        if cut.start > from {
            kept.push(TimeSpan {
                start: from,
                end: cut.start,
            });
        }
        from = from.max(cut.end);
    }
    if end > from {
        kept.push(TimeSpan { start: from, end });
    }
    kept
}

fn removed_before(cuts: &[TimeSpan], time: f64) -> f64 {
    let mut total = 0.0;
    for cut in cuts {
        if cut.start >= time {
            break;
        }
        total += cut.end.min(time) - cut.start;
    }
    total
}

fn in_intervals(time: f64, intervals: &[TimeSpan]) -> bool {
    intervals
        .iter()
        .any(|item| time >= item.start - 1e-6 && time < item.end - 1e-6)
}

fn pause_cuts(words: &[SpeechWord], cuts: &[TimeSpan], cap: f64, over: f64) -> Vec<TimeSpan> {
    let left: Vec<&SpeechWord> = words
        .iter()
        .filter(|w| !in_intervals(w.start, cuts))
        .collect();
    let mut extra = Vec::new();
    for pos in 1..left.len() {
        let kept = without_intervals(left[pos - 1].end, left[pos].start, cuts);
        let length: f64 = kept.iter().map(|p| p.end - p.start).sum();
        let mut excess = length - cap;
        if excess < 0.01 || length < over + 0.01 {
            continue;
        }
        let mut skip = cap / 2.0;
        for part in kept {
            if excess <= 0.0 {
                break;
            }
            let mut start = part.start;
            if skip > 0.0 {
                let used = skip.min(part.end - part.start);
                skip -= used;
                start += used;
            }
            let take = excess.min(part.end - start);
            if take > 0.0 {
                extra.push(TimeSpan {
                    start,
                    end: start + take,
                });
                excess -= take;
            }
        }
    }
    extra
}

fn is_join_anim(anim: &Animation) -> bool {
    anim.name() == JOIN_NAME_IN || anim.name() == JOIN_NAME_OUT
}

fn ripple_animations(list: &[Animation], map: &dyn Fn(f64) -> f64) -> Vec<Animation> {
    list.iter()
        .map(|anim| {
            let start = anim.start();
            let length = anim_duration(anim);
            let end = start + length;
            let mut copy = anim.clone();
            if matches!(anim, Animation::Composed(_)) || length <= 1.0 {
                let next_start = if matches!(anim, Animation::Out(_)) {
                    map(end) - length
                } else {
                    map(start)
                };
                if (next_start - start).abs() > 1e-12 {
                    set_anim_start(&mut copy, round3(next_start.max(0.0)));
                }
            } else {
                let next_start = map(start);
                let next_dur = round3((map(end) - next_start).max(0.05));
                set_anim_start(&mut copy, round3(next_start));
                match &mut copy {
                    Animation::In(t) | Animation::Out(t) | Animation::Custom(t) => {
                        t.duration = next_dur;
                    }
                    Animation::Counter(c) => c.duration = next_dur,
                    Animation::Effect(e) => e.duration = next_dur,
                    _ => {}
                }
            }
            copy
        })
        .collect()
}

struct PieceStretch {
    piece: Layer,
    start: f64,
    duration: f64,
    offset: f64,
    also: Vec<Layer>,
}

fn anim_dedup_key(anim: &Animation) -> String {
    let mut val = serde_json::to_value(anim).unwrap_or(Value::Null);
    if let Some(obj) = val.as_object_mut() {
        obj.remove("id");
    }
    val.to_string()
}

fn make_pieces(
    old_pieces: &[Layer],
    stretches: &[PieceStretch],
    map: Option<&dyn Fn(f64) -> f64>,
    morph: f64,
) -> Vec<Layer> {
    let head = &old_pieces[0];
    let base = speech_base_name(&head.name).to_string();
    let freeze = head.media_freeze;
    let mut used_ids: HashSet<String> = HashSet::new();

    let mut made: Vec<Layer> = stretches
        .iter()
        .enumerate()
        .map(|(number, stretch)| {
            let reuse = old_pieces.get(number);
            let same_layer = reuse.is_some_and(|r| r.id == stretch.piece.id)
                && !used_ids.contains(&stretch.piece.id);
            if same_layer {
                used_ids.insert(stretch.piece.id.clone());
            }
            let mut copy = stretch.piece.clone();
            copy.id = reuse.map(|r| r.id.clone()).unwrap_or_else(new_id);
            copy.name = if number == 0 {
                head.name.clone()
            } else {
                format!("{base}-{}", number + 1)
            };
            copy.media_start = round3(stretch.start);
            copy.media_offset = round3(stretch.offset);
            copy.media_duration = round3(stretch.duration);
            copy.playback_windows.clear();

            let first = number == 0 && matches!(freeze, MediaFreeze::First | MediaFreeze::Both);
            let last_one = number == stretches.len() - 1
                && matches!(freeze, MediaFreeze::Last | MediaFreeze::Both);
            copy.media_freeze = match (first, last_one) {
                (true, true) => MediaFreeze::Both,
                (true, false) => MediaFreeze::First,
                (false, true) => MediaFreeze::Last,
                (false, false) => MediaFreeze::None,
            };

            let mut anims: Vec<Animation> = copy
                .animations
                .into_iter()
                .filter(|a| !is_join_anim(a))
                .collect();
            let mut seen: HashSet<String> = anims.iter().map(anim_dedup_key).collect();
            for other in &stretch.also {
                for anim in &other.animations {
                    if is_join_anim(anim) {
                        continue;
                    }
                    let k = anim_dedup_key(anim);
                    if seen.insert(k) {
                        anims.push(anim.clone());
                    }
                }
            }
            if let Some(m) = map {
                anims = ripple_animations(&anims, m);
            }
            if !same_layer {
                for a in &mut anims {
                    set_anim_id(a, new_id());
                }
            }
            copy.animations = anims;
            copy.morph_in = if copy.layer_type == LayerType::Video && number > 0 {
                Some(morph)
            } else {
                None
            };
            copy
        })
        .collect();

    let count = made.len();
    for (number, piece) in made.iter_mut().enumerate() {
        let end = piece.media_start + piece.media_duration;
        let fade = JOIN_FADE.min(piece.media_duration / 3.0);
        let mut joins = Vec::new();
        if number > 0 {
            let target_vol = round3(volume_at(piece, piece.media_start + fade));
            joins.push(make_volume_anim(
                JOIN_NAME_IN,
                piece.media_start,
                fade,
                "linear",
                0.0,
                target_vol,
            ));
        }
        if number + 1 < count {
            let start_vol = round3(volume_at(piece, end - fade));
            joins.push(make_volume_anim(
                JOIN_NAME_OUT,
                end - fade,
                fade,
                "linear",
                start_vol,
                0.0,
            ));
        }
        piece.animations.extend(joins);
    }

    made
}

fn ripple_scene(
    document: &mut Document,
    scene_idx: usize,
    skip_layer_ids: &HashSet<String>,
    map: &dyn Fn(f64) -> f64,
) -> (String, String) {
    let mut moved_layers: HashSet<String> = HashSet::new();
    let background_moved;
    let old_length;
    let new_length;

    {
        let scene = &mut document.scenes[scene_idx];
        for item in &mut scene.layers {
            if skip_layer_ids.contains(&item.id) {
                continue;
            }
            let before = serde_json::json!([
                &item.animations,
                item.media_start,
                item.component_start,
                &item.playback_windows
            ])
            .to_string();
            item.animations = ripple_animations(&item.animations, map);
            if item.layer_type == LayerType::Component
                && let Some(cs) = item.component_start
            {
                item.component_start = Some(map(cs));
            }
            if has_media_play(item) {
                item.media_start = map(item.media_start);
            }
            for win in &mut item.playback_windows {
                win.start = map(win.start);
                win.end = map(win.end);
            }
            let after = serde_json::json!([
                &item.animations,
                item.media_start,
                item.component_start,
                &item.playback_windows
            ])
            .to_string();
            if before != after {
                moved_layers.insert(item.name.clone());
            }
        }
        let bg_before = serde_json::to_string(&scene.background_animations).unwrap_or_default();
        scene.background_animations = ripple_animations(&scene.background_animations, map);
        let bg_after = serde_json::to_string(&scene.background_animations).unwrap_or_default();
        background_moved = bg_before != bg_after;

        if let Some(assertions) = &mut scene.assertions {
            for a in assertions {
                if let Some(t) = a.time {
                    a.time = Some(map(t));
                }
            }
        }
        if let Some(rests) = &mut scene.rests {
            for r in rests.iter_mut() {
                r.at = map(r.at);
                r.until = map(r.until);
            }
            rests.retain(|r| r.until > r.at);
        }
        old_length = scene.duration;
        scene.duration = map(scene.duration).max(0.1);
        new_length = scene.duration;
        if let Some(tpl) = &mut scene.template {
            tpl.length = scene.duration;
        }
        if let Some(comp) = &mut scene.composition
            && let Some(obj) = comp.as_object_mut()
        {
            obj.insert("duration".to_string(), serde_json::json!(scene.duration));
        }
    }

    let mut cues_moved = 0usize;
    if let Some(cues) = &mut document.cues {
        for cue in cues.iter_mut() {
            let next = map(cue.time);
            if (next - cue.time).abs() > 1e-12 {
                cues_moved += 1;
                cue.time = next;
            }
        }
        cues.sort_by(|a, b| a.time.total_cmp(&b.time));
        if let Some(rhythm) = &mut document.rhythm {
            rhythm.offset = map(rhythm.offset);
        }
    }

    let others = format!(
        "{} other layer{}, {}{} cue{}",
        moved_layers.len(),
        if moved_layers.len() == 1 { "" } else { "s" },
        if background_moved {
            "the background, "
        } else {
            ""
        },
        cues_moved,
        if cues_moved == 1 { "" } else { "s" }
    );
    (format!("{old_length}s \u{2192} {new_length}s"), others)
}

/// Ripple insert or delete `by` seconds at `at` in `scene_id` (`shiftScene`).
pub fn shift_scene(
    document: &mut Document,
    scene_id: &str,
    at: f64,
    by: f64,
) -> Result<ShiftSceneReceipt, AudioPlanError> {
    let scene_idx = document
        .scenes
        .iter()
        .position(|s| s.id == scene_id)
        .ok_or_else(|| AudioPlanError::Plan(format!("Scene {scene_id} was not found.")))?;
    let duration = document.scenes[scene_idx].duration;
    if !(at >= 0.0 && at <= duration) {
        return Err(AudioPlanError::Plan(format!(
            "shift at {at} s is outside the scene (0 to {duration} s)."
        )));
    }
    if !by.is_finite() || by == 0.0 {
        return Err(AudioPlanError::Plan(
            "shift needs by: seconds to insert (positive) or take out (negative), not 0."
                .to_string(),
        ));
    }
    let gap_start = round3(at + by);
    if gap_start < 0.0 {
        return Err(AudioPlanError::Plan(format!(
            "shift by {by} s at {at} s would take out time before the scene starts; the most is {} s.",
            -at
        )));
    }

    if by < 0.0 {
        let inside = |time: f64| time > gap_start + 1e-6 && time < at - 1e-6;
        let mut blockers = Vec::new();
        for item in &document.scenes[scene_idx].layers {
            let mut times = Vec::new();
            for anim in &item.animations {
                times.push(anim.start());
                times.push(anim.start() + anim_duration(anim));
            }
            if has_media_play(item) {
                times.push(item.media_start);
                if let Some(range) = media_playback_range(item, duration)
                    && range.end.is_finite()
                    && range.end < duration - 1e-6
                {
                    times.push(range.end);
                }
            }
            if times.into_iter().any(inside) {
                blockers.push(format!("\"{}\"", item.name));
            }
        }
        if let Some(cues) = &document.cues {
            for cue in cues {
                if inside(cue.time) {
                    blockers.push(format!("cue \"{}\"", cue.name));
                }
            }
        }
        if !blockers.is_empty() {
            let shown: Vec<String> = blockers.iter().take(5).cloned().collect();
            let more = if blockers.len() > 5 {
                format!(" and {} more", blockers.len() - 5)
            } else {
                String::new()
            };
            return Err(AudioPlanError::Plan(format!(
                "shift by {by} s would take out {gap_start} to {at} s, but {}{more} start{} or end{} there, so they would overlap. Move or trim {} first, or take out less.",
                shown.join(", "),
                if blockers.len() == 1 { "s" } else { "" },
                if blockers.len() == 1 { "s" } else { "" },
                if blockers.len() == 1 { "it" } else { "them" }
            )));
        }
    }

    let map = |time: f64| {
        if time >= at - 1e-6 {
            round3(time + by)
        } else {
            round3(time)
        }
    };

    let beats: Vec<kino_schema::Cue> = document
        .cues
        .as_deref()
        .unwrap_or(&[])
        .iter()
        .filter(|c| MUSIC_CUE_KINDS.contains(&c.kind))
        .cloned()
        .collect();
    let staying = !beats.is_empty()
        && document.scenes[scene_idx].layers.iter().any(|item| {
            is_speech_type(item.layer_type)
                && !item.src.is_empty()
                && item.media_start < at - 1e-6
                && beats.iter().all(|cue| {
                    media_playback_range(item, duration)
                        .is_some_and(|r| cue.time >= r.start - 1e-6 && cue.time <= r.end + 1e-6)
                })
        });
    let saved_rhythm = document.rhythm.clone();
    if staying && let Some(cues) = &mut document.cues {
        cues.retain(|c| !MUSIC_CUE_KINDS.contains(&c.kind));
    }
    let across: Vec<String> = document.scenes[scene_idx]
        .layers
        .iter()
        .filter(|item| {
            has_media_play(item)
                && item.media_start < at - 1e-6
                && media_playback_range(item, duration).is_some_and(|r| r.end > at + 1e-6)
        })
        .map(|item| format!("\"{}\"", item.name))
        .collect();

    let empty = HashSet::new();
    let (scene_str, others) = ripple_scene(document, scene_idx, &empty, &map);

    if staying {
        let cues = document.cues.get_or_insert_with(Vec::new);
        cues.extend(beats);
        cues.sort_by(|a, b| a.time.total_cmp(&b.time));
        if saved_rhythm.is_some() {
            document.rhythm = saved_rhythm;
        }
    }

    let playing = if across.is_empty() {
        None
    } else {
        let shown: Vec<&str> = across.iter().take(4).map(String::as_str).collect();
        Some(format!(
            "{} play{} across {at} s and keep{} playing through the shift",
            shown.join(", "),
            if across.len() == 1 { "s" } else { "" },
            if across.len() == 1 { "s" } else { "" }
        ))
    };

    Ok(ShiftSceneReceipt {
        shift: format!(
            "{}{} s from {at} s{}",
            if by > 0.0 { "+" } else { "" },
            by,
            if by < 0.0 {
                format!(" (took out {gap_start} to {at} s)")
            } else {
                String::new()
            }
        ),
        scene: scene_str,
        moved: others,
        beats: staying.then(|| "beat cues stayed with their sound".to_string()),
        playing,
    })
}

/// Alias matching the brief's `shift_scene_ranges` name for ripple scene shifting.
pub fn shift_scene_ranges(
    document: &mut Document,
    scene_id: &str,
    at: f64,
    by: f64,
) -> Result<ShiftSceneReceipt, AudioPlanError> {
    shift_scene(document, scene_id, at, by)
}

#[derive(Debug, Clone)]
struct FileStretch {
    piece: Layer,
    start: f64,
    offset: f64,
    file_end: f64,
}

fn piece_stretches(pieces: &[&Layer], transcript: &Transcript) -> Vec<FileStretch> {
    let mut out: Vec<FileStretch> = pieces
        .iter()
        .filter_map(|&piece| {
            let range = media_playback_range(piece, f64::INFINITY)?;
            let file_end = if range.duration.is_finite() {
                range.offset + range.duration
            } else {
                transcript
                    .duration
                    .or(transcript.tail)
                    .unwrap_or(0.0)
                    .max(range.offset)
            };
            Some(FileStretch {
                piece: piece.clone(),
                start: range.start,
                offset: range.offset,
                file_end,
            })
        })
        .collect();
    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

fn in_stretches(time: f64, stretches: &[FileStretch]) -> bool {
    stretches
        .iter()
        .any(|s| time >= s.offset - 1e-6 && time < s.file_end - 1e-6)
}

fn cut_indices_from_stretches(stretches: &[FileStretch], transcript: &Transcript) -> Vec<usize> {
    if stretches.len() < 2 {
        return Vec::new();
    }
    let from = stretches
        .iter()
        .map(|s| s.offset)
        .fold(f64::INFINITY, f64::min);
    let to = stretches
        .iter()
        .map(|s| s.file_end)
        .fold(f64::NEG_INFINITY, f64::max);
    transcript
        .words
        .iter()
        .enumerate()
        .filter(|(_, w)| {
            w.start >= from - 1e-6 && w.start < to - 1e-6 && !in_stretches(w.start, stretches)
        })
        .map(|(i, _)| i)
        .collect()
}

/// Transcript indices cut out of a voice that no piece currently plays (`cutWordsOf`).
pub fn cut_words_of(pieces: &[&Layer], transcript: &Transcript) -> HashSet<usize> {
    let stretches = piece_stretches(pieces, transcript);
    let mut cut: HashSet<usize> = pieces.iter().flat_map(|p| cut_words_extra(p)).collect();
    cut.extend(cut_indices_from_stretches(&stretches, transcript));
    cut.into_iter()
        .filter(|&idx| {
            transcript
                .words
                .get(idx)
                .is_some_and(|w| !in_stretches(w.start, &stretches))
        })
        .collect()
}

/// Transcript indices cut out between the first and last played stretches (`cutSpeechIndices`).
pub fn cut_speech_indices(pieces: &[&Layer], transcript: &Transcript) -> Vec<usize> {
    cut_indices_from_stretches(&piece_stretches(pieces, transcript), transcript)
}

fn morph_of(
    value: Option<MorphSetting>,
    pieces: &[Layer],
    op_type: &str,
) -> Result<f64, AudioPlanError> {
    if pieces[0].layer_type != LayerType::Video {
        if let Some(MorphSetting::Seconds(_)) = value {
            return Err(fail(
                op_type,
                format!(
                    "morph needs a video voice; \"{}\" is {}.",
                    pieces[0].name,
                    pieces[0].layer_type.as_str()
                ),
            ));
        }
        return Ok(0.0);
    }
    match value {
        Some(MorphSetting::Off) => Ok(0.0),
        None => Ok(pieces
            .iter()
            .skip(1)
            .find_map(|p| p.morph_in)
            .unwrap_or(MORPH_DEFAULT)),
        Some(MorphSetting::Seconds(v)) => {
            if !(MORPH_MIN..=MORPH_MAX).contains(&v) {
                return Err(fail(
                    op_type,
                    format!(
                        "morph is the morph cut's length in seconds ({MORPH_MIN} to {MORPH_MAX}, for example {MORPH_DEFAULT}) or false for plain cuts."
                    ),
                ));
            }
            Ok(round3(v))
        }
    }
}

fn morph_note(made: &[Layer]) -> Option<String> {
    let joins: Vec<&Layer> = made
        .iter()
        .filter(|p| p.morph_in.is_some_and(|m| m > 0.0))
        .collect();
    if joins.is_empty() {
        return None;
    }
    let len = joins[0].morph_in.unwrap_or(0.0);
    Some(format!(
        "{len}s morph cut at {} join{} (render only: a join between two different shots stays a cut; the live preview shows plain cuts); morph:false for plain cuts",
        joins.len(),
        if joins.len() == 1 { "" } else { "s" }
    ))
}

fn caption_note(document: &Document, scene: &Scene, name: &str) -> Option<String> {
    let has_caption = scene
        .layers
        .iter()
        .any(|l| l.role == Some(LayerRole::Caption))
        || document
            .cues
            .as_deref()
            .unwrap_or(&[])
            .iter()
            .any(|c| matches!(c.kind, CueKind::Word | CueKind::Line));
    has_caption.then(|| {
        format!(
            "captions made before this change no longer match the voice: run add_captions {{speech:\"{name}\"}} again"
        )
    })
}

fn remember_ripple(made: &mut [Layer], ripple: bool) {
    for p in made.iter_mut() {
        set_cut_ripple_extra(p, None);
    }
    if !ripple && made.len() > 1 {
        set_cut_ripple_extra(&mut made[0], Some(false));
    }
}

fn remember_cut(
    made: &mut [Layer],
    old_pieces: &[Layer],
    added: &[usize],
    restored: &[usize],
    transcript: &Transcript,
) {
    let back: HashSet<usize> = restored.iter().copied().collect();
    let mut cut: Vec<usize> = old_pieces
        .iter()
        .flat_map(cut_words_extra)
        .chain(added.iter().copied())
        .filter(|idx| !back.contains(idx))
        .collect();
    cut.sort_unstable();
    cut.dedup();
    for p in made.iter_mut() {
        set_cut_words_extra(p, &[]);
        set_heard_with_extra(p, None);
    }
    if cut.is_empty() {
        return;
    }
    set_cut_words_extra(&mut made[0], &cut);
    if let Some(names) = &transcript.names
        && !names.is_empty()
    {
        set_heard_with_extra(&mut made[0], Some(names));
    }
}

fn replace_pieces(scene: &mut Scene, old_ids: &HashSet<String>, first_id: &str, made: Vec<Layer>) {
    let at = scene
        .layers
        .iter()
        .position(|l| l.id == first_id)
        .unwrap_or(scene.layers.len());
    scene.layers.retain(|l| !old_ids.contains(&l.id));
    let insert_at = at.min(scene.layers.len());
    for (offset, layer) in made.into_iter().enumerate() {
        scene.layers.insert(insert_at + offset, layer);
    }
}

const RIPPLE_FALSE_NOTE: &str =
    "ripple:false: only the voice moved; other layers, cues and the scene length kept their times";

/// Non-destructively split a speech layer to remove words/spans/pauses or restore them (`applyCutSpeech`).
pub fn apply_cut_speech(
    document: &mut Document,
    op: &CutSpeechOp,
) -> Result<CutSpeechReceipt, AudioPlanError> {
    let op_type = "cut_speech";
    let scene_idx = document
        .scenes
        .iter()
        .position(|s| s.id == op.scene_id)
        .ok_or_else(|| AudioPlanError::Plan(format!("Scene {} was not found.", op.scene_id)))?;

    let old_pieces: Vec<Layer> = {
        let scene = &document.scenes[scene_idx];
        let layer = scene.layers.iter().find(|l| l.id == op.layer_id);
        check_speech_layer(scene, layer, op_type)?
            .into_iter()
            .cloned()
            .collect()
    };
    let morph = morph_of(op.morph, &old_pieces, op_type)?;

    if let Some(restore) = &op.restore {
        if op.words.is_some() || op.spans.is_some() || op.pauses.is_some() {
            return Err(fail(
                op_type,
                "restore puts cut words back; send it in its own cut_speech, without words, spans or pauses.",
            ));
        }
        let ripple = op
            .ripple
            .unwrap_or_else(|| cut_ripple_extra(&old_pieces[0]) != Some(false));
        return restore_speech(
            document,
            scene_idx,
            &old_pieces,
            &op.transcript,
            restore,
            ripple,
            morph,
        );
    }

    if op.words.is_none() && op.spans.is_none() && op.pauses.is_none() {
        return Err(fail(
            op_type,
            "give words (transcript indices from inspect speech:<layer>), spans [{from, to}] in scene seconds, pauses (a pace: natural, tight or fast; or the longest pause to keep, in seconds), or restore (indices to put back, or \"all\").",
        ));
    }

    let ripple = op.ripple.unwrap_or(true);
    let scene_duration = document.scenes[scene_idx].duration;
    let piece_refs: Vec<&Layer> = old_pieces.iter().collect();
    let words = speech_words(&document.scenes[scene_idx], &piece_refs, &op.transcript);
    let head_name = old_pieces[0].name.clone();
    let head_id = old_pieces[0].id.clone();

    let mut cuts: Vec<TimeSpan> = Vec::new();
    if let Some(word_indices) = &op.words {
        if word_indices.is_empty() || word_indices.len() > 5000 {
            return Err(fail(
                op_type,
                "words must be a list of transcript indices (whole numbers from inspect speech:<layer>).",
            ));
        }
        let mut by_index: HashMap<usize, Vec<&SpeechWord>> = HashMap::new();
        for w in &words {
            by_index.entry(w.index).or_default().push(w);
        }
        let missing: Vec<usize> = word_indices
            .iter()
            .copied()
            .filter(|idx| !by_index.contains_key(idx))
            .collect();
        if !missing.is_empty() {
            let shown: Vec<String> = missing.iter().take(8).map(|i| i.to_string()).collect();
            return Err(fail(
                op_type,
                format!(
                    "word{} {} {} not play in \"{head_name}\" (already cut, or outside the transcript's 0-{}); inspect speech:{head_name} lists the words that play.",
                    if missing.len() > 1 { "s" } else { "" },
                    shown.join(", "),
                    if missing.len() > 1 { "do" } else { "does" },
                    op.transcript.words.len().saturating_sub(1)
                ),
            ));
        }
        let unique: HashSet<usize> = word_indices.iter().copied().collect();
        for index in unique {
            for word in &by_index[&index] {
                if let Some(pid) = &word.piece_id
                    && let Some(piece) = old_pieces.iter().find(|p| &p.id == pid)
                    && let Some(range) = media_playback_range(piece, scene_duration)
                {
                    let next_file = op
                        .transcript
                        .words
                        .get(index + 1)
                        .and_then(|w| w.cut)
                        .or(op.transcript.tail)
                        .unwrap_or(op.transcript.words[index].end);
                    let end = range.end.min(range.start + (next_file - range.offset));
                    cuts.push(TimeSpan {
                        start: word.cut,
                        end: end.max(word.end),
                    });
                }
            }
        }
    }

    if let Some(spans) = &op.spans {
        if spans.is_empty() || spans.len() > 1000 {
            return Err(fail(
                op_type,
                "spans must be a list of {from, to} in scene seconds.",
            ));
        }
        for item in spans {
            if !item.from.is_finite()
                || !item.to.is_finite()
                || item.to <= item.from
                || item.from < 0.0
            {
                return Err(fail(
                    op_type,
                    format!(
                        "each span is {{from, to}} in scene seconds with to after from, not ({}, {}).",
                        item.from, item.to
                    ),
                ));
            }
            cuts.push(TimeSpan {
                start: item.from.max(0.0),
                end: item.to.min(scene_duration),
            });
        }
    }

    let mut shortened = 0usize;
    if let Some(pauses) = op.pauses {
        let existing_merged = merged_intervals(&cuts);
        let extra = match pauses {
            PauseSetting::Pace(pace) => {
                let (over, keep) = pace.over_and_keep();
                pause_cuts(&words, &existing_merged, keep, over)
            }
            PauseSetting::Seconds(sec) => {
                if !sec.is_finite() || !(0.05..=10.0).contains(&sec) {
                    return Err(fail(
                        op_type,
                        "pauses is a pace (natural, tight, fast) or the longest pause to keep between words, in seconds (0.05 to 10), for example 0.4.",
                    ));
                }
                pause_cuts(&words, &existing_merged, sec, sec)
            }
        };
        let unique_words: HashSet<Option<usize>> = extra
            .iter()
            .map(|c| words.iter().position(|w| w.start >= c.end - 1e-6))
            .collect();
        shortened = unique_words.len();
        cuts.extend(extra);
    }

    let clamped: Vec<TimeSpan> = cuts
        .into_iter()
        .map(|c| TimeSpan {
            start: c.start.max(0.0),
            end: c.end.min(scene_duration),
        })
        .collect();
    let removed = merged_intervals(&clamped);
    let total: f64 = removed.iter().map(|c| c.end - c.start).sum();
    if total < 0.001 {
        return Err(fail(
            op_type,
            "nothing to cut: the words or spans given are not played, and no pause is longer than pauses.",
        ));
    }

    let map = |time: f64| round3(time - removed_before(&removed, time));
    let removed_words: Vec<usize> = words
        .iter()
        .filter(|w| in_intervals(w.start, &removed))
        .map(|w| w.index)
        .collect();

    let mut stretches = Vec::new();
    for piece in &old_pieces {
        let Some(range) = media_playback_range(piece, scene_duration) else {
            continue;
        };
        for part in without_intervals(range.start, range.end, &removed) {
            if part.end - part.start < 0.005 {
                continue;
            }
            stretches.push(PieceStretch {
                piece: piece.clone(),
                start: map(part.start),
                duration: part.end - part.start,
                offset: range.offset + (part.start - range.start),
                also: Vec::new(),
            });
        }
    }
    stretches.sort_by(|a, b| a.start.total_cmp(&b.start));
    if stretches.is_empty() {
        return Err(fail(
            op_type,
            format!("that would cut all of \"{head_name}\"; delete the layer instead."),
        ));
    }

    let mut made = make_pieces(
        &old_pieces,
        &stretches,
        if ripple { Some(&map) } else { None },
        morph,
    );
    remember_ripple(&mut made, ripple);
    remember_cut(&mut made, &old_pieces, &removed_words, &[], &op.transcript);

    let old_ids: HashSet<String> = old_pieces.iter().map(|p| p.id.clone()).collect();
    let rippled = if ripple {
        Some(ripple_scene(document, scene_idx, &old_ids, &map))
    } else {
        None
    };

    let pieces_count = made.len();
    let morph_msg = morph_note(&made);
    replace_pieces(&mut document.scenes[scene_idx], &old_ids, &head_id, made);
    let cap_note = caption_note(document, &document.scenes[scene_idx], &head_name);

    let shifts: Vec<String> = removed
        .iter()
        .take(8)
        .map(|c| {
            format!(
                "after {}s \u{2212}{}s",
                map(c.start),
                round3(removed_before(&removed, c.end))
            )
        })
        .collect();

    Ok(CutSpeechReceipt {
        layer: head_name,
        removed: Some(round3(total)),
        restored: None,
        words: (!removed_words.is_empty()).then_some(removed_words.len()),
        pauses: (shortened > 0).then_some(shortened),
        pieces: pieces_count,
        scene: rippled.as_ref().map(|(s, _)| s.clone()),
        moved: rippled.as_ref().map(|(_, others)| {
            format!(
                "{}{}: {others} moved earlier",
                shifts.join(", "),
                if removed.len() > 8 {
                    format!(" (+{} more cuts)", removed.len() - 8)
                } else {
                    String::new()
                }
            )
        }),
        note: (!ripple).then(|| RIPPLE_FALSE_NOTE.to_string()),
        morph: morph_msg,
        captions: cap_note,
    })
}

/// Alias matching the brief's `plan_cut_speech` name: clones `document`, applies `cut_speech`,
/// and returns `(updated_document, receipt)`.
pub fn plan_cut_speech(
    document: &Document,
    op: &CutSpeechOp,
) -> Result<(Document, CutSpeechReceipt), AudioPlanError> {
    let mut next = document.clone();
    let receipt = apply_cut_speech(&mut next, op)?;
    Ok((next, receipt))
}

fn restore_speech(
    document: &mut Document,
    scene_idx: usize,
    old_pieces: &[Layer],
    transcript: &Transcript,
    restore: &RestoreSpec,
    ripple: bool,
    morph: f64,
) -> Result<CutSpeechReceipt, AudioPlanError> {
    let op_type = "cut_speech";
    let head = &old_pieces[0];
    let head_name = head.name.clone();
    let head_id = head.id.clone();
    let piece_refs: Vec<&Layer> = old_pieces.iter().collect();
    let stretches = piece_stretches(&piece_refs, transcript);
    if stretches.is_empty() {
        return Err(fail(
            op_type,
            format!("\"{head_name}\" plays nothing in this scene."),
        ));
    }
    let played = merged_intervals(
        &stretches
            .iter()
            .map(|s| TimeSpan {
                start: s.offset,
                end: s.file_end,
            })
            .collect::<Vec<_>>(),
    );
    let mut wanted = Vec::new();
    let restored_words: Vec<usize>;

    match restore {
        RestoreSpec::All => {
            restored_words = cut_indices_from_stretches(&stretches, transcript);
            for i in 1..played.len() {
                wanted.push(TimeSpan {
                    start: played[i - 1].end,
                    end: played[i].start,
                });
            }
            if wanted.is_empty() {
                return Err(fail(
                    op_type,
                    format!("nothing to restore: \"{head_name}\" is one piece with no cut in it."),
                ));
            }
        }
        RestoreSpec::Indices(indices) => {
            if indices.is_empty() || indices.len() > 5000 {
                return Err(fail(
                    op_type,
                    "restore is a list of transcript indices to put back (cut words; inspect speech:<layer> lists them) or \"all\".",
                ));
            }
            if let Some(&bad) = indices.iter().find(|&&i| i >= transcript.words.len()) {
                return Err(fail(
                    op_type,
                    format!(
                        "restore takes transcript indices (whole numbers 0-{}), not {bad}.",
                        transcript.words.len().saturating_sub(1)
                    ),
                ));
            }
            let playing: Vec<usize> = indices
                .iter()
                .copied()
                .filter(|&i| in_intervals(transcript.words[i].start, &played))
                .collect();
            if !playing.is_empty() {
                let shown: Vec<String> = playing.iter().take(8).map(|i| i.to_string()).collect();
                return Err(fail(
                    op_type,
                    format!(
                        "word{} {} already play{} in \"{head_name}\"; restore only words that do not play (inspect speech:{head_name} lists the cut ones).",
                        if playing.len() > 1 { "s" } else { "" },
                        shown.join(", "),
                        if playing.len() > 1 { "" } else { "s" }
                    ),
                ));
            }
            let mut uniq: Vec<usize> = indices.to_vec();
            uniq.sort_unstable();
            uniq.dedup();
            restored_words = uniq;
            for &index in &restored_words {
                let word = &transcript.words[index];
                let next = transcript
                    .words
                    .get(index + 1)
                    .and_then(|w| w.cut)
                    .or(transcript.tail)
                    .unwrap_or(word.end);
                wanted.push(TimeSpan {
                    start: word.cut.unwrap_or(word.start),
                    end: next.max(word.end),
                });
            }
        }
    }

    let parts: Vec<TimeSpan> = merged_intervals(&wanted)
        .into_iter()
        .flat_map(|item| without_intervals(item.start, item.end, &played))
        .filter(|part| part.end - part.start >= 0.005)
        .collect();
    if parts.is_empty() {
        return Err(fail(
            op_type,
            "nothing to restore: those words already play.",
        ));
    }

    struct Addition {
        piece: Layer,
        point: f64,
        offset: f64,
        duration: f64,
    }
    let additions: Vec<Addition> = parts
        .iter()
        .map(|part| {
            let before = stretches
                .iter()
                .filter(|s| s.file_end <= part.start + 1e-6)
                .max_by(|a, b| a.file_end.total_cmp(&b.file_end));
            let point = before
                .map(|b| b.start + (b.file_end - b.offset))
                .unwrap_or(stretches[0].start);
            Addition {
                piece: before
                    .map(|b| b.piece.clone())
                    .unwrap_or_else(|| head.clone()),
                point: round3(point),
                offset: part.start,
                duration: part.end - part.start,
            }
        })
        .collect();

    let map = |time: f64| -> f64 {
        let added: f64 = additions
            .iter()
            .filter(|a| a.point <= time + 1e-6)
            .map(|a| a.duration)
            .sum();
        round3(time + added)
    };

    let mut all: Vec<PieceStretch> = stretches
        .iter()
        .map(|s| PieceStretch {
            piece: s.piece.clone(),
            start: map(s.start),
            offset: s.offset,
            duration: s.file_end - s.offset,
            also: Vec::new(),
        })
        .collect();
    for item in &additions {
        let earlier_added: f64 = additions
            .iter()
            .filter(|o| {
                o.point < item.point - 1e-6
                    || ((o.point - item.point).abs() <= 1e-6 && o.offset < item.offset)
            })
            .map(|o| o.duration)
            .sum();
        all.push(PieceStretch {
            piece: item.piece.clone(),
            start: item.point + earlier_added,
            offset: item.offset,
            duration: item.duration,
            also: Vec::new(),
        });
    }
    all.sort_by(|a, b| {
        a.start
            .total_cmp(&b.start)
            .then_with(|| a.offset.total_cmp(&b.offset))
    });

    let mut joined: Vec<PieceStretch> = Vec::new();
    for stretch in all {
        if let Some(last) = joined.last_mut()
            && (last.offset + last.duration - stretch.offset).abs() < 2e-3
            && (last.start + last.duration - stretch.start).abs() < 2e-3
        {
            last.duration = stretch.offset + stretch.duration - last.offset;
            if stretch.piece.id != last.piece.id {
                last.also.push(stretch.piece);
            }
            continue;
        }
        joined.push(stretch);
    }

    let mut made = make_pieces(
        old_pieces,
        &joined,
        if ripple { Some(&map) } else { None },
        morph,
    );
    remember_ripple(&mut made, cut_ripple_extra(head) != Some(false));
    remember_cut(&mut made, old_pieces, &[], &restored_words, transcript);

    let old_ids: HashSet<String> = old_pieces.iter().map(|p| p.id.clone()).collect();
    let rippled = if ripple {
        Some(ripple_scene(document, scene_idx, &old_ids, &map))
    } else {
        None
    };

    let pieces_count = made.len();
    let morph_msg = morph_note(&made);
    replace_pieces(&mut document.scenes[scene_idx], &old_ids, &head_id, made);
    let cap_note = caption_note(document, &document.scenes[scene_idx], &head_name);

    let total: f64 = additions.iter().map(|a| a.duration).sum();
    let shifts: Vec<String> = additions
        .iter()
        .take(8)
        .map(|a| format!("after {}s +{}s", a.point, round3(a.duration)))
        .collect();

    Ok(CutSpeechReceipt {
        layer: head_name,
        removed: None,
        restored: Some(round3(total)),
        words: Some(restored_words.len()),
        pauses: None,
        pieces: pieces_count,
        scene: rippled.as_ref().map(|(s, _)| s.clone()),
        moved: rippled.as_ref().map(|(_, others)| {
            format!(
                "{}{}: {others} moved later",
                shifts.join(", "),
                if additions.len() > 8 {
                    format!(" (+{} more)", additions.len() - 8)
                } else {
                    String::new()
                }
            )
        }),
        note: (!ripple).then(|| RIPPLE_FALSE_NOTE.to_string()),
        morph: morph_msg,
        captions: cap_note,
    })
}
