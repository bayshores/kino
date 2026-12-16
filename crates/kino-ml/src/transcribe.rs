//! Local speech transcription via `whisper-cli` (Homebrew `whisper.cpp` with Apple Silicon Metal).
//!
//! Ported from `backend/speech/transcribe.mjs`, `backend/speech/words.mjs`, and
//! `backend/speech/name-hint.mjs`, returning word-timed transcripts compatible with
//! `kino_audio_plan::speech::Transcript`.

use std::collections::{BTreeMap, HashSet};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::sync::Arc;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use kino_audio_plan::speech::{
    EnglishSegment, NO_SPACE_LANGUAGES, ReheardEntry, Transcript, TranscriptWord as AudioPlanWord,
};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::process::Command;
use tokio::sync::Semaphore;

use crate::MlError;

/// Canonical Whisper sample rate (16 kHz mono).
pub const SPEECH_SAMPLE_RATE: u32 = 16_000;
/// Loudness envelope frame duration in seconds (10 ms).
pub const FRAME_SECONDS: f64 = 0.01;
/// Samples per 10 ms frame at 16 kHz.
pub const FRAME_SAMPLES: usize = 160;
/// Whisper attention DTW shift measured against forced alignment (`words.mjs`).
pub const DTW_SHIFT: f64 = -0.14;
/// Onset snap search window before/after shifted start (`words.mjs`).
pub const SNAP_BEFORE: f64 = 0.15;
pub const SNAP_AFTER: f64 = 0.10;
/// Clips shorter than this return an empty transcript without invoking `whisper-cli`.
pub const MIN_SPEECH_SECONDS: f64 = 0.5;
/// Chunks shorter than 1 s are zero-padded so `whisper.cpp` reads them accurately.
pub const MIN_CHUNK_SECONDS: f64 = 1.0;
/// Maximum concurrent `whisper-cli` runs per transcriber instance.
pub const MAX_WHISPER_RUNS: usize = 2;
/// Verbatim prompt encouraging Whisper to transcribe fillers and restarts.
pub const VERBATIM_PROMPT: &str = "Um, uh, I I mean, like, we we went there.";
/// Current transcript schema version matching `backend/speech/transcribe.mjs`.
pub const TRANSCRIPT_VERSION: u32 = 2;
/// Minimum language detection confidence to switch off English.
pub const LANG_SURE: f64 = 0.5;

/// Pinned metadata for the multilingual Whisper model (`ggml-small.bin`).
#[derive(Debug, Clone, Copy)]
pub struct WhisperModelSpec {
    pub file: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

pub const MULTILINGUAL_MODEL: WhisperModelSpec = WhisperModelSpec {
    file: "ggml-small.bin",
    url: "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-small.bin",
    bytes: 487_601_967,
    sha256: "1be3a9b2063867b937e64e2ec7483364a79917e157fa98c5d94b5c1fffea987b",
};

const FILLER_WORDS: &[&str] = &["um", "uh", "er", "erm", "ah", "hmm", "mm", "uhm", "umm"];
const NOT_NAMES: &[&str] = &["i", "im", "ive", "id", "ill", "ok", "okay", "tv", "vs"];
const MAX_NAMES: usize = 12;

const LOOP_RUN: usize = 4;
const LOOP_LONG: usize = 7;
const LOOP_SURE: f64 = 0.7;
const LOOP_STEP: f64 = 0.15;
const PHRASE_MIN: usize = 3;
const PHRASE_RUN: usize = 3;
const PHRASE_LONGEST: usize = 12;

const UNSURE_P: f64 = 0.5;
const SENTENCE_GAP: f64 = 0.7;
const REHEAR_MARGIN: f64 = 0.15;
const REHEAR_SHORTEST: f64 = 0.5;
const REHEAR_LONGEST: f64 = 12.0;
const LONG_FILE_SECONDS: f64 = 8.0;
const KEEP_SHARE: f64 = 0.75;
const SAME_SHARE: f64 = 0.4;

fn round_dp(value: f64, places: i32) -> f64 {
    let factor = 10.0_f64.powi(places);
    (value * factor).round() / factor
}

fn plain_word(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|&c| c.is_alphanumeric() || c == '\'')
        .collect()
}

fn has_letter_or_digit(text: &str) -> bool {
    text.chars().any(|c| c.is_alphanumeric())
}

fn has_letter(text: &str) -> bool {
    text.chars().any(|c| c.is_alphabetic())
}

pub fn is_no_space_language(lang: &str) -> bool {
    NO_SPACE_LANGUAGES.contains(&lang)
}

// ---- Public Request / Result / Async Transcriber Trait --------------------------------------

/// Request parameters for speech transcription.
#[derive(Debug, Clone)]
pub struct TranscribeRequest {
    pub audio_path: PathBuf,
    pub model_path: Option<PathBuf>,
    pub language: Option<String>,
    pub threads: Option<usize>,
    /// Project proper names to inject into Whisper's prompt (`name-hint.mjs`).
    pub names: Vec<String>,
    /// Timeout for each `whisper-cli` invocation (default: 5 minutes).
    pub timeout: Duration,
}

impl TranscribeRequest {
    pub fn new(audio_path: impl Into<PathBuf>) -> Self {
        Self {
            audio_path: audio_path.into(),
            model_path: None,
            language: None,
            threads: None,
            names: Vec::new(),
            timeout: Duration::from_secs(300),
        }
    }
}

/// Word-level timestamp returned by a transcription backend.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptWord {
    pub text: String,
    pub start_sec: f64,
    pub end_sec: f64,
    pub confidence: Option<f32>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cut_sec: Option<f64>,
    #[serde(default)]
    pub unclear: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub heard: Option<String>,
}

impl From<&TranscriptWord> for AudioPlanWord {
    fn from(word: &TranscriptWord) -> Self {
        Self {
            text: word.text.clone(),
            start: word.start_sec,
            end: word.end_sec,
            p: word.confidence.map(|c| c as f64).unwrap_or(1.0),
            cut: word.cut_sec,
            unclear: word.unclear,
        }
    }
}

/// Full transcription output from a `Transcriber` implementation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TranscriptResult {
    pub version: u32,
    pub model: Option<String>,
    pub language: Option<String>,
    pub language_p: Option<f64>,
    pub duration_sec: Option<f64>,
    pub tail_sec: Option<f64>,
    pub text: String,
    pub words: Vec<TranscriptWord>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub english: Vec<EnglishSegment>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub reheard: Vec<ReheardEntry>,
}

impl TranscriptResult {
    /// Convert into `kino_audio_plan::speech::Transcript` for downstream speech-cutting,
    /// caption planning, and clip readouts.
    pub fn to_audio_plan_transcript(&self) -> Transcript {
        Transcript {
            words: self.words.iter().map(AudioPlanWord::from).collect(),
            tail: self.tail_sec,
            duration: self.duration_sec,
            model: self.model.clone(),
            language: self.language.clone(),
            language_p: self.language_p,
            names: if self.names.is_empty() {
                None
            } else {
                Some(self.names.clone())
            },
            english: if self.english.is_empty() {
                None
            } else {
                Some(self.english.clone())
            },
            reheard: if self.reheard.is_empty() {
                None
            } else {
                Some(self.reheard.clone())
            },
        }
    }
}

/// Boxed future alias for object-safe async `Transcriber` methods.
pub type TranscribeFuture<'a> =
    Pin<Box<dyn Future<Output = Result<TranscriptResult, MlError>> + Send + 'a>>;

/// Backend-agnostic async speech transcription interface.
///
/// Implementations may wrap `whisper-cli`, an ONNX/CoreML pipeline, or a test stub.
pub trait Transcriber: Send + Sync {
    fn backend_name(&self) -> &'static str;
    fn is_available(&self) -> bool;
    fn transcribe<'a>(&'a self, request: &'a TranscribeRequest) -> TranscribeFuture<'a>;
}

// ---- Loudness, Silence Chunking, Onsets, Snapping, Loop Detection (`words.mjs`) -------------

/// Time interval `[start, end]` in seconds.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct TimeSpan {
    pub start: f64,
    pub end: f64,
}

/// Silence-chunking parameters (`COARSE` and `FINE` passes in `transcribe.mjs`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ChunkConfig {
    pub min_silence: f64,
    pub target: f64,
    pub max: f64,
}

pub const COARSE_CHUNKS: ChunkConfig = ChunkConfig {
    min_silence: 0.2,
    target: 5.0,
    max: 15.0,
};

pub const FINE_CHUNKS: ChunkConfig = ChunkConfig {
    min_silence: 0.15,
    target: 1.5,
    max: 8.0,
};

/// Precomputed sound loudness envelope for onset snapping and cut placement.
#[derive(Debug, Clone)]
pub struct SoundEnvelope {
    pub db: Vec<f32>,
    pub level: f32,
    pub quiet: Vec<TimeSpan>,
    pub duration: f64,
}

impl SoundEnvelope {
    /// Analyze 16 kHz mono samples into 10 ms loudness frames, silence threshold, and quiet spans.
    pub fn from_samples(samples: &[f32]) -> Self {
        let duration = samples.len() as f64 / SPEECH_SAMPLE_RATE as f64;
        let db = energy_frames(samples);
        let level = silence_level(&db);
        let quiet = silences(&db, level, 0.1);
        Self {
            db,
            level,
            quiet,
            duration,
        }
    }
}

/// Loudness in dB of each 10 ms frame (160 samples at 16 kHz).
pub fn energy_frames(samples: &[f32]) -> Vec<f32> {
    let count = samples.len() / FRAME_SAMPLES;
    let mut db = Vec::with_capacity(count);
    for frame in 0..count {
        let start = frame * FRAME_SAMPLES;
        let mut sum = 0.0_f64;
        for &s in &samples[start..start + FRAME_SAMPLES] {
            sum += (s as f64) * (s as f64);
        }
        let val = 10.0 * (sum / FRAME_SAMPLES as f64 + 1e-10).log10();
        db.push(val as f32);
    }
    db
}

fn percentile(values: &[f32], share: f64) -> f32 {
    if values.is_empty() {
        return -100.0;
    }
    let mut sorted = values.to_vec();
    sorted.sort_by(|a, b| a.total_cmp(b));
    let idx = ((share * sorted.len() as f64).floor() as usize).min(sorted.len() - 1);
    sorted[idx]
}

/// Level in dB under which a frame is silence: one-third of the way from noise floor to voice.
pub fn silence_level(db: &[f32]) -> f32 {
    let floor = percentile(db, 0.1);
    let voice = percentile(db, 0.9);
    floor + ((voice - floor) / 3.0).max(6.0)
}

/// Runs of silent frames at least `min_sec` seconds long.
pub fn silences(db: &[f32], level: f32, min_sec: f64) -> Vec<TimeSpan> {
    let mut runs = Vec::new();
    let mut from: Option<usize> = None;
    for frame in 0..=db.len() {
        let quiet = frame < db.len() && db[frame] < level;
        if quiet && from.is_none() {
            from = Some(frame);
        }
        if !quiet
            && let Some(start_frame) = from.take()
            && (frame - start_frame) as f64 * FRAME_SECONDS >= min_sec - 1e-9
        {
            runs.push(TimeSpan {
                start: start_frame as f64 * FRAME_SECONDS,
                end: frame as f64 * FRAME_SECONDS,
            });
        }
    }
    runs
}

/// Sound onset times in seconds: crossing above `level` after >= 30 ms silence, or a >= 9 dB
/// rise within 40 ms out of an internal speech dip (`words.mjs onsets()`).
pub fn onsets(db: &[f32], level: f32) -> Vec<f64> {
    let mut found = Vec::new();
    let mut quiet_for = 0usize;
    for frame in 0..db.len() {
        if db[frame] < level {
            quiet_for += 1;
            continue;
        }
        if quiet_for >= 3 {
            found.push(frame as f64 * FRAME_SECONDS);
        } else if frame >= 1 && frame + 4 < db.len() {
            let prev_prev = if frame >= 2 {
                db[frame - 2]
            } else {
                f32::INFINITY
            };
            let dip = db[frame - 1] <= db[frame] && db[frame - 1] < prev_prev;
            let peak_ahead = db[frame + 1]
                .max(db[frame + 2])
                .max(db[frame + 3])
                .max(db[frame + 4]);
            if dip && peak_ahead - db[frame - 1] >= 9.0 {
                found.push(frame as f64 * FRAME_SECONDS);
            }
        }
        quiet_for = 0;
    }
    found
}

/// Split `duration` seconds at midpoints of silences >= `config.min_silence` into chunks
/// near `config.target` seconds and never exceeding `config.max` when a silence allows splitting.
/// Purely silent chunks are omitted.
pub fn chunks(duration: f64, quiet: &[TimeSpan], config: ChunkConfig) -> Vec<TimeSpan> {
    let cuts: Vec<(f64, f64)> = quiet
        .iter()
        .filter(|run| {
            run.end - run.start >= config.min_silence && run.start > 0.0 && run.end < duration
        })
        .map(|run| ((run.start + run.end) * 0.5, run.end - run.start))
        .collect();

    let mut parts = Vec::new();
    let mut start = 0.0_f64;
    if let Some(lead) = quiet.iter().find(|run| run.start == 0.0) {
        start = (lead.end - 0.1).max(0.0);
    }

    while start < duration - 0.05 {
        let ahead: Vec<(f64, f64)> = cuts
            .iter()
            .copied()
            .filter(|&(at, _)| at > start + 0.5)
            .collect();
        let mut next = ahead
            .iter()
            .copied()
            .find(|&(at, _)| at - start >= config.target && at - start <= config.max);
        if next.is_none() && duration - start > config.max {
            next = ahead
                .iter()
                .copied()
                .filter(|&(at, _)| at - start <= config.max)
                .max_by(|a, b| a.1.total_cmp(&b.1));
        }
        let end = next.map(|(at, _)| at).unwrap_or(duration);
        parts.push(TimeSpan { start, end });
        start = end;
    }

    parts
        .into_iter()
        .filter(|part| {
            !quiet
                .iter()
                .any(|run| run.start <= part.start + 0.02 && run.end >= part.end - 0.02)
        })
        .collect()
}

/// Remove filler words and adjacent 1..=3 word repeats (`words.mjs withoutSlips`).
pub fn without_slips(texts: &[&str]) -> String {
    let mut list: Vec<String> = texts
        .iter()
        .map(|t| plain_word(t))
        .filter(|w| !w.is_empty() && !FILLER_WORDS.contains(&w.as_str()))
        .collect();

    let mut changed = true;
    while changed {
        changed = false;
        'size_loop: for size in (1..=3).rev() {
            if 2 * size > list.len() {
                continue;
            }
            for i in 0..=(list.len() - 2 * size) {
                if list[i..i + size] == list[i + size..i + 2 * size] {
                    list.drain(i..i + size);
                    changed = true;
                    break 'size_loop;
                }
            }
        }
    }
    list.join(" ")
}

/// Raw word parsed directly from `whisper-cli -ojf` JSON output before onset snapping.
#[derive(Debug, Clone, PartialEq)]
pub struct RawWhisperWord {
    pub text: String,
    pub at: f64,
    pub dtw: bool,
    pub own: f64,
    pub end: f64,
    pub p: f64,
}

/// Raw segment parsed from `whisper-cli -ojf` JSON output (used for translations `-tr` and vocals).
#[derive(Debug, Clone, PartialEq)]
pub struct WhisperSegment {
    pub from: f64,
    pub to: f64,
    pub text: String,
    pub p: f64,
}

fn is_special_token(trimmed: &str) -> bool {
    trimmed.starts_with("[_") || trimmed.starts_with("<|")
}

fn is_opening_bracket_token(trimmed: &str) -> bool {
    !trimmed.is_empty() && trimmed.chars().all(|c| matches!(c, '[' | '(' | '*'))
}

/// Parse words from `whisper-cli -ojf` JSON output (`transcribe.mjs wordsFromWhisper`).
///
/// Tokens starting with whitespace begin a new word; punctuation and word pieces join the
/// previous word. Special tokens (`[_BEG_]`, `<|...|>`), are skipped. Opening bracket tokens
/// (`[`, `(`, `*`) attach to the following word so sound tags like `[Singing]` stay intact.
/// Uses `t_dtw / 100.0` when `t_dtw >= 0`, else `offsets.from / 1000.0`.
pub fn words_from_whisper_json(json: &Value, segment_words: bool) -> Vec<RawWhisperWord> {
    struct AccWord {
        text: String,
        at: f64,
        dtw: bool,
        own: f64,
        end: f64,
        ps: Vec<f64>,
    }

    let mut words: Vec<AccWord> = Vec::new();
    let mut open = String::new();

    let Some(segments) = json.get("transcription").and_then(|v| v.as_array()) else {
        return Vec::new();
    };

    for segment in segments {
        let mut first = segment_words;
        let Some(tokens) = segment.get("tokens").and_then(|v| v.as_array()) else {
            continue;
        };
        for token in tokens {
            let text = token.get("text").and_then(|v| v.as_str()).unwrap_or("");
            let trimmed = text.trim();
            if text.is_empty() || is_special_token(trimmed) {
                continue;
            }
            let own = token
                .get("offsets")
                .and_then(|o| o.get("from"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
                / 1000.0;
            let end = token
                .get("offsets")
                .and_then(|o| o.get("to"))
                .and_then(|v| v.as_f64())
                .unwrap_or(0.0)
                / 1000.0;
            let dtw = token
                .get("t_dtw")
                .and_then(|v| v.as_f64())
                .filter(|&t| t >= 0.0)
                .map(|t| t / 100.0);
            let p = token.get("p").and_then(|v| v.as_f64()).unwrap_or(1.0);

            let starts_word =
                text.chars().next().is_some_and(char::is_whitespace) || words.is_empty() || first;
            first = false;
            let letters = has_letter_or_digit(text);

            if starts_word && !letters && is_opening_bracket_token(trimmed) {
                open.push_str(trimmed);
                continue;
            }

            if !open.is_empty() && letters {
                let combined = format!("{open}{trimmed}");
                open.clear();
                words.push(AccWord {
                    text: combined,
                    at: dtw.unwrap_or(own),
                    dtw: dtw.is_some(),
                    own,
                    end,
                    ps: vec![p],
                });
            } else if starts_word && letters {
                words.push(AccWord {
                    text: trimmed.to_string(),
                    at: dtw.unwrap_or(own),
                    dtw: dtw.is_some(),
                    own,
                    end,
                    ps: vec![p],
                });
            } else if let Some(last) = words.last_mut() {
                last.text.push_str(trimmed);
                if end > last.end {
                    last.end = end;
                }
                if letters {
                    last.ps.push(p);
                }
            }
        }
    }

    words
        .into_iter()
        .map(|w| {
            let p = if segment_words {
                w.ps.iter().sum::<f64>() / (w.ps.len().max(1) as f64)
            } else {
                w.ps.iter().copied().fold(f64::INFINITY, f64::min)
            };
            RawWhisperWord {
                text: w.text,
                at: w.at,
                dtw: w.dtw,
                own: w.own,
                end: w.end,
                p: if p.is_finite() { p } else { 1.0 },
            }
        })
        .collect()
}

/// Parse segment-level summaries from `whisper-cli -ojf` JSON output.
pub fn segments_from_whisper_json(json: &Value) -> Vec<WhisperSegment> {
    let Some(segments) = json.get("transcription").and_then(|v| v.as_array()) else {
        return Vec::new();
    };
    segments
        .iter()
        .map(|segment| {
            let tokens = segment
                .get("tokens")
                .and_then(|v| v.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter(|tok| {
                            let t = tok.get("text").and_then(|v| v.as_str()).unwrap_or("");
                            has_letter(t) && !is_special_token(t.trim())
                        })
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let p = if tokens.is_empty() {
                0.0
            } else {
                tokens
                    .iter()
                    .map(|tok| tok.get("p").and_then(|v| v.as_f64()).unwrap_or(1.0))
                    .sum::<f64>()
                    / tokens.len() as f64
            };
            WhisperSegment {
                from: segment
                    .get("offsets")
                    .and_then(|o| o.get("from"))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0)
                    / 1000.0,
                to: segment
                    .get("offsets")
                    .and_then(|o| o.get("to"))
                    .and_then(|v| v.as_f64())
                    .unwrap_or(0.0)
                    / 1000.0,
                text: segment
                    .get("text")
                    .and_then(|v| v.as_str())
                    .unwrap_or("")
                    .trim()
                    .to_string(),
                p,
            }
        })
        .collect()
}

/// Merge coarse and fine chunk passes (`words.mjs mergePasses`).
pub fn merge_passes(
    coarse: &[RawWhisperWord],
    fine: &[Vec<RawWhisperWord>],
    fine_parts: &[TimeSpan],
) -> Vec<RawWhisperWord> {
    let mut words = coarse.to_vec();
    for (part, extra) in fine_parts.iter().zip(fine.iter()) {
        let inside = |w: &RawWhisperWord| w.at >= part.start && w.at < part.end;
        let mine: Vec<&RawWhisperWord> = words.iter().filter(|w| inside(w)).collect();
        if extra.len() <= mine.len() {
            continue;
        }
        let extra_texts: Vec<&str> = extra.iter().map(|w| w.text.as_str()).collect();
        let mine_texts: Vec<&str> = mine.iter().map(|w| w.text.as_str()).collect();
        if without_slips(&extra_texts) != without_slips(&mine_texts) {
            continue;
        }
        if let Some(first) = words.iter().position(inside) {
            let mut next = Vec::with_capacity(words.len() - mine.len() + extra.len());
            next.extend_from_slice(&words[..first]);
            next.extend_from_slice(extra);
            next.extend_from_slice(&words[first + mine.len()..]);
            words = next;
        } else {
            let mut next = Vec::with_capacity(words.len() + extra.len());
            next.extend(words.iter().filter(|w| w.at < part.start).cloned());
            next.extend_from_slice(extra);
            next.extend(words.iter().filter(|w| w.at >= part.end).cloned());
            words = next;
        }
    }
    words
}

/// Intermediate snapped word before cut-point and loop annotation.
#[derive(Debug, Clone, PartialEq)]
pub struct SnappedWord {
    pub text: String,
    pub start: f64,
    pub end: f64,
    pub p: f64,
    pub unclear: bool,
    pub index: Option<usize>,
}

/// Snap word starts to nearest audio onsets and trim word ends to silence (`words.mjs snapWords`).
pub fn snap_words(words: &[RawWhisperWord], sound: &SoundEnvelope) -> Vec<SnappedWord> {
    let starts = onsets(&sound.db, sound.level);
    let silent_at = |time: f64| -> bool {
        let frame = (time / FRAME_SECONDS).floor() as usize;
        frame < sound.db.len() && sound.db[frame] < sound.level
    };

    let mut out: Vec<SnappedWord> = Vec::with_capacity(words.len());
    let mut floor = 0.0_f64;

    for (idx, word) in words.iter().enumerate() {
        let mut start = (word.at + if word.dtw { DTW_SHIFT } else { 0.0 }).max(floor);
        let lo = (start - SNAP_BEFORE).max(floor);
        let hi = start + SNAP_AFTER;
        if let Some(&nearest) = starts
            .iter()
            .filter(|&&t| t >= lo && t <= hi)
            .min_by(|a, b| (*a - start).abs().total_cmp(&(*b - start).abs()))
        {
            start = nearest;
        } else if silent_at(start)
            && let Some(run) = sound
                .quiet
                .iter()
                .find(|item| item.start <= start + 1e-9 && item.end > start)
            && run.end - start <= 1.0
        {
            start = run.end;
        }
        start = start.max(floor).min(sound.duration);
        out.push(SnappedWord {
            text: word.text.clone(),
            start,
            end: start,
            p: word.p,
            unclear: false,
            index: Some(idx),
        });
        floor = start + 0.05;
    }

    for i in 0..out.len() {
        let next = if i + 1 < out.len() {
            out[i + 1].start
        } else {
            sound.duration
        };
        let stop = sound
            .quiet
            .iter()
            .find(|run| run.start > out[i].start + 0.05 && run.start < next);
        let mut end = stop.map(|r| r.start).unwrap_or(next).min(next);
        if end - out[i].start < 0.05 {
            end = (out[i].start + 0.05).min(next);
        }
        out[i].end = end;
    }

    out
}

/// Extend non-space-language phrase ends to Whisper's own end when it precedes the next phrase.
pub fn said_to_end(
    mut snapped: Vec<SnappedWord>,
    heard: &[RawWhisperWord],
    language: &str,
    duration: f64,
) -> Vec<SnappedWord> {
    if !is_no_space_language(language) {
        return snapped;
    }
    let len = snapped.len();
    for i in 0..len {
        let next = if i + 1 < len {
            snapped[i + 1].start
        } else {
            duration
        };
        if let Some(raw) = heard.get(i)
            && raw.end.is_finite()
            && raw.end > snapped[i].end
        {
            snapped[i].end = raw.end.min(next).min(duration);
        }
    }
    snapped
}

/// Insert `(unclear)` spans for loud un-transcribed stretches >= 0.25 s (`words.mjs withUnclear`).
pub fn with_unclear(words: Vec<SnappedWord>, sound: &SoundEnvelope) -> Vec<SnappedWord> {
    let mut loud = Vec::new();
    let mut from = 0.0_f64;
    for run in sound.quiet.iter().chain(std::iter::once(&TimeSpan {
        start: sound.duration,
        end: sound.duration,
    })) {
        if run.start - from >= 0.25 {
            loud.push(TimeSpan {
                start: from,
                end: run.start,
            });
        }
        from = run.end;
    }

    let mut out = words;
    for part in loud {
        let covered = out.iter().any(|w| w.start < part.end && w.end > part.start);
        if covered {
            continue;
        }
        let start_frame = (part.start / FRAME_SECONDS).floor() as usize;
        let end_frame = ((part.end / FRAME_SECONDS).ceil() as usize).min(sound.db.len());
        let mut peak = f32::NEG_INFINITY;
        for &level in sound.db.iter().take(end_frame).skip(start_frame) {
            peak = peak.max(level);
        }
        if peak >= sound.level + 6.0 {
            out.push(SnappedWord {
                text: "(unclear)".to_string(),
                start: part.start,
                end: part.end,
                p: 0.0,
                unclear: true,
                index: None,
            });
        }
    }

    out.sort_by(|a, b| a.start.total_cmp(&b.start));
    out
}

/// Compute quietest cut point before each word and tail cut point (`words.mjs withCuts`).
pub fn with_cuts(words: &[SnappedWord], db: &[f32], duration: f64) -> (Vec<TranscriptWord>, f64) {
    let quietest = |from: f64, to: f64| -> f64 {
        if db.is_empty() {
            return to;
        }
        let mut best = to;
        let mut low = f32::INFINITY;
        let lo = (from / FRAME_SECONDS).floor().max(0.0) as usize;
        let hi = ((to / FRAME_SECONDS).floor().max(0.0) as usize).min(db.len() - 1);
        for (frame, &level) in db.iter().enumerate().take(hi + 1).skip(lo) {
            if level < low {
                low = level;
                best = frame as f64 * FRAME_SECONDS + FRAME_SECONDS * 0.5;
            }
        }
        best.clamp(from, to)
    };

    let mut out = Vec::with_capacity(words.len());
    for (i, word) in words.iter().enumerate() {
        let mut from = if i > 0 {
            words[i - 1].end.max(word.start - 0.12)
        } else {
            word.start - 0.12
        };
        if word.start - from < 0.05 {
            from = if i > 0 {
                (words[i - 1].start + 0.02).max(word.start - 0.05)
            } else {
                word.start - 0.05
            };
        }
        let cut = quietest(from.max(0.0), word.start);
        out.push(TranscriptWord {
            text: word.text.clone(),
            start_sec: round_dp(word.start, 3),
            end_sec: round_dp(word.end, 3),
            confidence: Some(round_dp(word.p, 2) as f32),
            cut_sec: Some(round_dp(cut, 3)),
            unclear: word.unclear,
            heard: None,
        });
    }

    let tail = match words.last() {
        Some(last) => round_dp(quietest(last.end, (last.end + 0.3).min(duration)), 3),
        None => round_dp(duration, 3),
    };
    (out, tail)
}

/// Mark Whisper hallucination loops as unclear without changing word positions (`words.mjs markLoops`).
pub fn mark_loops(words: &[TranscriptWord]) -> Vec<TranscriptWord> {
    let mut out = words.to_vec();
    let keys: Vec<String> = words
        .iter()
        .map(|w| {
            if w.unclear {
                String::new()
            } else {
                plain_word(&w.text)
            }
        })
        .collect();

    let mut at = 0usize;
    while at < words.len() {
        let mut best: Option<(usize, usize, bool)> = None; // (count, length, is_phrase)
        for size in 1..=PHRASE_LONGEST {
            if at + size > words.len() {
                break;
            }
            let unit = &keys[at..at + size];
            if unit.iter().any(|k| k.is_empty()) || (size == 2 && unit[0] == unit[1]) {
                continue;
            }
            let mut count = 1usize;
            while at + (count + 1) * size <= words.len()
                && &keys[at + count * size..at + (count + 1) * size] == unit
            {
                count += 1;
            }
            let min_count = if size >= PHRASE_MIN {
                PHRASE_RUN
            } else {
                LOOP_RUN
            };
            if count >= min_count {
                let total_len = count * size;
                if best.is_none_or(|(_, prev_len, _)| total_len > prev_len) {
                    best = Some((count, total_len, size >= PHRASE_MIN));
                }
            }
        }

        let Some((count, length, is_phrase)) = best else {
            at += 1;
            continue;
        };

        let run = &words[at..at + length];
        let mean_p = run
            .iter()
            .map(|w| w.confidence.map(|c| c as f64).unwrap_or(1.0))
            .sum::<f64>()
            / run.len() as f64;
        let mut steps: Vec<f64> = run
            .windows(2)
            .map(|pair| pair[1].start_sec - pair[0].start_sec)
            .collect();
        steps.sort_by(|a, b| a.total_cmp(b));
        let median_step = steps.get(steps.len() / 2).copied().unwrap_or(f64::INFINITY);

        if is_phrase || count >= LOOP_LONG || mean_p < LOOP_SURE || median_step < LOOP_STEP {
            for item in &mut out[at..at + length] {
                item.heard = Some(item.text.clone());
                item.text = "(unclear)".to_string();
                item.unclear = true;
            }
        }
        at += length;
    }

    out
}

/// Candidate unsure sentence to rehear alone (`words.mjs unsureSentences`).
#[derive(Debug, Clone, PartialEq)]
pub struct UnsureSentence {
    pub start: f64,
    pub end: f64,
    pub from: usize,
    pub to: usize,
}

fn ends_sentence(text: &str) -> bool {
    let trimmed = text.trim_end_matches(['"', '\'', '\u{201D}']);
    trimmed.ends_with('.') || trimmed.ends_with('?') || trimmed.ends_with('!')
}

/// Identify unsure sentences in long files (>= 8 s) worth re-hearing alone.
pub fn unsure_sentences(words: &[SnappedWord], duration: f64) -> Vec<UnsureSentence> {
    if duration < LONG_FILE_SECONDS || words.is_empty() {
        return Vec::new();
    }
    let mut groups: Vec<Vec<usize>> = Vec::new();
    let mut current: Vec<usize> = Vec::new();

    for (i, word) in words.iter().enumerate() {
        if !current.is_empty() && word.start - words[i - 1].end >= SENTENCE_GAP {
            groups.push(std::mem::take(&mut current));
        }
        current.push(i);
        if !word.unclear && ends_sentence(&word.text) {
            groups.push(std::mem::take(&mut current));
        }
    }
    if !current.is_empty() {
        groups.push(current);
    }

    let mut out = Vec::new();
    for group in groups {
        let heard_indices: Vec<usize> = group
            .iter()
            .filter_map(|&idx| (!words[idx].unclear).then(|| words[idx].index).flatten())
            .collect();
        if heard_indices.is_empty() {
            continue;
        }
        let has_unclear = group.iter().any(|&idx| words[idx].unclear);
        let has_low_p = group
            .iter()
            .any(|&idx| !words[idx].unclear && words[idx].p < UNSURE_P);
        if !has_unclear && !has_low_p {
            continue;
        }

        let first_idx = group[0];
        let last_idx = *group.last().expect("non-empty group");
        let before_end = if first_idx > 0 {
            words[first_idx - 1].end
        } else {
            0.0
        };
        let after_start = if last_idx + 1 < words.len() {
            words[last_idx + 1].start
        } else {
            duration
        };
        let start = (words[first_idx].start - REHEAR_MARGIN)
            .max(before_end)
            .max(0.0);
        let end = (words[last_idx].end + REHEAR_MARGIN)
            .min(after_start)
            .min(duration);
        let span = end - start;
        if (REHEAR_SHORTEST..=REHEAR_LONGEST).contains(&span) {
            out.push(UnsureSentence {
                start,
                end,
                from: heard_indices[0],
                to: *heard_indices.last().expect("non-empty heard"),
            });
        }
    }
    out
}

/// Replace unsure sentences with higher-confidence second readings (`words.mjs betterReadings`).
pub fn better_readings(
    heard: &[RawWhisperWord],
    sentences: &[UnsureSentence],
    readings: &[Vec<RawWhisperWord>],
) -> (Vec<RawWhisperWord>, Vec<ReheardEntry>) {
    let mean_p = |list: &[RawWhisperWord]| -> f64 {
        if list.is_empty() {
            0.0
        } else {
            list.iter().map(|w| w.p).sum::<f64>() / list.len() as f64
        }
    };
    let text_of = |list: &[RawWhisperWord]| -> String {
        list.iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ")
    };
    let shared_count = |first: &[RawWhisperWord], second: &[RawWhisperWord]| -> usize {
        let mut left: Vec<String> = second.iter().map(|w| plain_word(&w.text)).collect();
        let mut count = 0usize;
        for w in first {
            let key = plain_word(&w.text);
            if let Some(pos) = left.iter().position(|x| x == &key) {
                left.remove(pos);
                count += 1;
            }
        }
        count
    };
    let looped_count = |list: &[RawWhisperWord]| -> usize {
        let tmp: Vec<TranscriptWord> = list
            .iter()
            .map(|w| TranscriptWord {
                text: w.text.clone(),
                start_sec: w.at,
                end_sec: w.end,
                confidence: Some(w.p as f32),
                cut_sec: None,
                unclear: false,
                heard: None,
            })
            .collect();
        mark_loops(&tmp).iter().filter(|w| w.unclear).count()
    };

    let mut words = heard.to_vec();
    let mut reheard = Vec::with_capacity(sentences.len());

    for i in (0..sentences.len()).rev() {
        let s = &sentences[i];
        if s.to >= words.len() || s.from > s.to {
            continue;
        }
        let first = words[s.from..=s.to].to_vec();
        let second: Vec<RawWhisperWord> = readings
            .get(i)
            .map(|list| {
                list.iter()
                    .filter(|w| w.at >= s.start - 0.05 && w.at < s.end)
                    .cloned()
                    .collect()
            })
            .unwrap_or_default();

        let like = if !first.is_empty() && looped_count(&first) * 2 >= first.len() {
            !second.is_empty() && looped_count(&second) == 0
        } else {
            let min_keep = (first.len() as f64 * KEEP_SHARE).ceil() as usize;
            let min_same = (first.len() as f64 * SAME_SHARE).ceil() as usize;
            second.len() >= min_keep && shared_count(&first, &second) >= min_same
        };

        let first_p = mean_p(&first);
        let second_p = mean_p(&second);
        let better = like && second_p > first_p;
        if better {
            words.splice(s.from..=s.to, second.iter().cloned());
        }

        reheard.push(ReheardEntry {
            start: round_dp(s.start, 2),
            end: round_dp(s.end, 2),
            first: text_of(&first),
            second: text_of(&second),
            p: [round_dp(first_p, 2), round_dp(second_p, 2)],
            kept: if better {
                "second".to_string()
            } else {
                "first".to_string()
            },
        });
    }

    reheard.reverse();
    (words, reheard)
}

// ---- Name-Hint Prompting (`name-hint.mjs`) --------------------------------------------------

/// Extract up to 12 proper names from project text for Whisper prompting (`name-hint.mjs namesIn`).
pub fn names_in(texts: &[&str]) -> Vec<String> {
    struct Entry {
        text: String,
        count: usize,
        first: usize,
    }

    let not_names: HashSet<&str> = NOT_NAMES.iter().copied().collect();
    let mut found: BTreeMap<String, Entry> = BTreeMap::new();
    let mut order = 0usize;

    for &text in texts {
        if text.trim().is_empty() {
            continue;
        }
        let letter_count = text.chars().filter(|c| c.is_alphabetic()).count();
        let upper_count = text.chars().filter(|c| c.is_uppercase()).count();
        let shouted = letter_count > 0 && (upper_count as f64) > 0.6 * (letter_count as f64);

        // Title Case check: most words of >= 3 letters after the first start with an uppercase letter.
        let alpha_words = extract_alpha_words(text);
        let long_after_first: Vec<&str> = alpha_words
            .iter()
            .skip(1)
            .copied()
            .filter(|w| w.chars().count() >= 3)
            .collect();
        let titled = long_after_first.len() >= 2
            && (long_after_first
                .iter()
                .filter(|w| w.chars().next().is_some_and(char::is_uppercase))
                .count() as f64)
                > 0.6 * (long_after_first.len() as f64);

        let chars: Vec<(usize, char)> = text.char_indices().collect();
        let mut ci = 0usize;
        while ci < chars.len() {
            if !chars[ci].1.is_alphabetic() {
                ci += 1;
                continue;
            }
            let start_ci = ci;
            ci += 1;
            while ci < chars.len() && chars[ci].1.is_alphanumeric() {
                ci += 1;
            }
            // Optional possessive / contraction suffix `'x` or `’x`.
            if ci + 1 < chars.len()
                && matches!(chars[ci].1, '\'' | '\u{2019}')
                && chars[ci + 1].1.is_alphabetic()
            {
                ci += 1;
                while ci < chars.len() && chars[ci].1.is_alphabetic() {
                    ci += 1;
                }
            }
            let end_ci = ci;

            let byte_start = chars[start_ci].0;
            let byte_end = if end_ci < chars.len() {
                chars[end_ci].0
            } else {
                text.len()
            };
            let raw_token = &text[byte_start..byte_end];

            // Skip identifiers, paths, and addresses (`BRAIN_URL`, `os.getenv`, `a/b`).
            let prev_char = start_ci.checked_sub(1).map(|idx| chars[idx].1);
            let next_char = chars.get(end_ci).map(|&(_, c)| c);
            let next_next_char = chars.get(end_ci + 1).map(|&(_, c)| c);
            if prev_char.is_some_and(|c| matches!(c, '_' | '.' | '/' | '\\' | '=')) {
                continue;
            }
            if next_char.is_some_and(|c| matches!(c, '_' | '/' | '\\' | '=' | '('))
                || (next_char == Some('.') && next_next_char.is_some_and(char::is_alphabetic))
            {
                continue;
            }

            // Check whether preceded by a word character (or `,`/`;`) followed by whitespace.
            let after_word = is_after_word(&chars, start_ci);

            let word = strip_possessive_s(raw_token);
            let char_len = word.chars().count();
            if !(2..=24).contains(&char_len) || word.chars().any(char::is_numeric) {
                continue;
            }

            let mut wchars = word.chars();
            let first_char = wchars.next().unwrap();
            let capital = first_char.is_uppercase();
            let all_alpha = word.chars().all(char::is_alphabetic);
            let inner_capital =
                all_alpha && word.chars().any(char::is_lowercase) && wchars.any(char::is_uppercase);
            let all_capitals = !shouted && char_len <= 6 && word.chars().all(char::is_uppercase);

            if !(inner_capital || all_capitals || (capital && after_word && !shouted && !titled)) {
                continue;
            }

            let key = word.to_lowercase();
            let stripped_key: String = key
                .chars()
                .filter(|&c| !matches!(c, '\'' | '\u{2019}'))
                .collect();
            if not_names.contains(stripped_key.as_str()) {
                continue;
            }

            found
                .entry(key)
                .and_modify(|e| e.count += 1)
                .or_insert_with(|| {
                    order += 1;
                    Entry {
                        text: word.to_string(),
                        count: 1,
                        first: order,
                    }
                });
        }
    }

    let mut entries: Vec<Entry> = found.into_values().collect();
    entries.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.first.cmp(&b.first)));
    entries
        .into_iter()
        .take(MAX_NAMES)
        .map(|e| e.text)
        .collect()
}

fn extract_alpha_words(text: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let mut start: Option<usize> = None;
    for (idx, c) in text.char_indices() {
        if c.is_alphabetic() {
            if start.is_none() {
                start = Some(idx);
            }
        } else if let Some(s) = start.take() {
            out.push(&text[s..idx]);
        }
    }
    if let Some(s) = start {
        out.push(&text[s..]);
    }
    out
}

fn is_after_word(chars: &[(usize, char)], start_ci: usize) -> bool {
    if start_ci < 2 {
        return false;
    }
    // Look up to 3 chars back: must end with >=1 whitespace immediately preceded by alnum/`,`/`;`.
    let window_start = start_ci.saturating_sub(3);
    let mut idx = start_ci;
    let mut saw_ws = false;
    while idx > window_start && chars[idx - 1].1.is_whitespace() {
        saw_ws = true;
        idx -= 1;
    }
    saw_ws
        && idx > window_start
        && (chars[idx - 1].1.is_alphanumeric() || matches!(chars[idx - 1].1, ',' | ';'))
}

fn strip_possessive_s(word: &str) -> &str {
    for suffix in ["'s", "'S", "\u{2019}s", "\u{2019}S"] {
        if let Some(stripped) = word.strip_suffix(suffix) {
            return stripped;
        }
    }
    word
}

/// Build Whisper's `--prompt` string (`transcribe.mjs whisperPrompt`).
pub fn whisper_prompt(names: &[String], verbatim: bool) -> String {
    let list = if names.is_empty() {
        String::new()
    } else {
        format!("{}.", names.join(", "))
    };
    if verbatim {
        if list.is_empty() {
            VERBATIM_PROMPT.to_string()
        } else {
            format!("{VERBATIM_PROMPT} {list}")
        }
    } else {
        list
    }
}

// ---- WAV I/O Helpers (16 kHz Mono PCM16) ----------------------------------------------------

/// Encode 16 kHz mono float samples (`[-1, 1]`) as a 16-bit PCM WAV byte buffer.
pub fn pcm16_wav_bytes(samples: &[f32], sample_rate: u32) -> Vec<u8> {
    let data_bytes = (samples.len() * 2) as u32;
    let mut buf = Vec::with_capacity(44 + data_bytes as usize);
    buf.extend_from_slice(b"RIFF");
    buf.extend_from_slice(&(36 + data_bytes).to_le_bytes());
    buf.extend_from_slice(b"WAVEfmt ");
    buf.extend_from_slice(&16_u32.to_le_bytes()); // PCM chunk size
    buf.extend_from_slice(&1_u16.to_le_bytes()); // PCM format
    buf.extend_from_slice(&1_u16.to_le_bytes()); // mono
    buf.extend_from_slice(&sample_rate.to_le_bytes());
    buf.extend_from_slice(&(sample_rate * 2).to_le_bytes()); // byte rate
    buf.extend_from_slice(&2_u16.to_le_bytes()); // block align
    buf.extend_from_slice(&16_u16.to_le_bytes()); // bits per sample
    buf.extend_from_slice(b"data");
    buf.extend_from_slice(&data_bytes.to_le_bytes());
    for &s in samples {
        let clamped = s.clamp(-1.0, 1.0);
        let q = (clamped * 32767.0).round() as i16;
        buf.extend_from_slice(&q.to_le_bytes());
    }
    buf
}

fn clip_wav_bytes(samples: &[f32], part: TimeSpan) -> Vec<u8> {
    let start =
        ((part.start * SPEECH_SAMPLE_RATE as f64).floor().max(0.0) as usize).min(samples.len());
    let end = ((part.end * SPEECH_SAMPLE_RATE as f64).ceil().max(0.0) as usize).min(samples.len());
    let slice = if end > start {
        &samples[start..end]
    } else {
        &[]
    };
    let min_samples = (MIN_CHUNK_SECONDS * SPEECH_SAMPLE_RATE as f64) as usize;
    if slice.len() >= min_samples {
        pcm16_wav_bytes(slice, SPEECH_SAMPLE_RATE)
    } else {
        let mut padded = vec![0.0_f32; min_samples];
        padded[..slice.len()].copy_from_slice(slice);
        pcm16_wav_bytes(&padded, SPEECH_SAMPLE_RATE)
    }
}

// ---- Whisper CLI Configuration & Model Discovery --------------------------------------------

/// Extract the `--dtw` model identifier (`tiny`, `base`, `small`, `medium`, `large-v1..3`,
/// with optional `.en`) from a ggml model filename (`transcribe.mjs whisperSetup`).
pub fn dtw_model_name(model_path: &Path) -> Option<String> {
    let name = model_name_from_path(model_path);
    for base in [
        "large-v3", "large-v2", "large-v1", "medium", "small", "base", "tiny",
    ] {
        let en = format!("{base}.en");
        if name.starts_with(&en) {
            return Some(en);
        }
        if name.starts_with(base) {
            return Some(base.to_string());
        }
    }
    None
}

/// Clean model name (`ggml-small.en.bin` -> `small.en`).
pub fn model_name_from_path(model_path: &Path) -> String {
    let file = model_path
        .file_name()
        .and_then(|s| s.to_str())
        .unwrap_or("unknown");
    let stripped = file.strip_prefix("ggml-").unwrap_or(file);
    stripped
        .strip_suffix(".bin")
        .unwrap_or(stripped)
        .to_string()
}

/// Default English Whisper model search paths (`transcribe.mjs defaultModelPaths`).
pub fn default_english_model_paths(home: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(h) = home {
        paths.push(h.join(".kino").join("models").join("ggml-small.en.bin"));
        paths.push(h.join(".kino").join("models").join("ggml-base.en.bin"));
    }
    paths.push(PathBuf::from(
        "/opt/homebrew/share/whisper-cpp/ggml-small.en.bin",
    ));
    paths.push(PathBuf::from(
        "/opt/homebrew/share/whisper-cpp/ggml-base.en.bin",
    ));
    paths.push(PathBuf::from(
        "/usr/local/share/whisper-cpp/ggml-small.en.bin",
    ));
    paths
}

/// Default multilingual Whisper model search paths (`transcribe.mjs languageModelPaths`).
pub fn default_multilingual_model_paths(home: Option<&Path>) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    if let Some(h) = home {
        paths.push(h.join(".kino").join("models").join(MULTILINGUAL_MODEL.file));
        paths.push(h.join(".kino").join("models").join("ggml-base.bin"));
    }
    paths.push(PathBuf::from(
        "/opt/homebrew/share/whisper-cpp/ggml-small.bin",
    ));
    paths
}

fn user_home_dir() -> Option<PathBuf> {
    std::env::var_os("HOME").map(PathBuf::from)
}

fn discover_whisper_binary() -> PathBuf {
    if let Ok(env_cli) = std::env::var("KINO_WHISPER_CLI") {
        let trimmed = env_cli.trim();
        if !trimmed.is_empty() {
            return PathBuf::from(trimmed);
        }
    }
    for candidate in [
        "/opt/homebrew/bin/whisper-cli",
        "/usr/local/bin/whisper-cli",
    ] {
        let p = PathBuf::from(candidate);
        if p.is_file() {
            return p;
        }
    }
    PathBuf::from("whisper-cli")
}

/// Configuration for the `whisper-cli` transcription backend.
#[derive(Debug, Clone)]
pub struct WhisperCliConfig {
    pub binary_path: PathBuf,
    pub default_model_path: Option<PathBuf>,
    pub multilingual_model_path: Option<PathBuf>,
    pub ffmpeg_path: PathBuf,
    pub default_threads: usize,
}

impl Default for WhisperCliConfig {
    fn default() -> Self {
        Self::discover()
    }
}

impl WhisperCliConfig {
    /// Discover local `whisper-cli`, English `ggml-small.en.bin`, and multilingual `ggml-small.bin`.
    pub fn discover() -> Self {
        let home = user_home_dir();
        let default_model_path = std::env::var("KINO_WHISPER_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                default_english_model_paths(home.as_deref())
                    .into_iter()
                    .find(|p| p.is_file())
            });

        let multilingual_model_path = std::env::var("KINO_WHISPER_LANG_MODEL")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .map(PathBuf::from)
            .or_else(|| {
                default_multilingual_model_paths(home.as_deref())
                    .into_iter()
                    .find(|p| p.is_file())
            });

        let ffmpeg_path = if Path::new("/opt/homebrew/bin/ffmpeg").is_file() {
            PathBuf::from("/opt/homebrew/bin/ffmpeg")
        } else {
            PathBuf::from("ffmpeg")
        };

        Self {
            binary_path: discover_whisper_binary(),
            default_model_path,
            multilingual_model_path,
            ffmpeg_path,
            default_threads: 4,
        }
    }

    pub fn binary_exists(&self) -> bool {
        if self.binary_path.is_file() {
            return true;
        }
        // Check PATH if configured as a bare command name.
        if self.binary_path.components().count() == 1
            && let Ok(path_var) = std::env::var("PATH")
        {
            for dir in std::env::split_paths(&path_var) {
                if dir.join(&self.binary_path).is_file() {
                    return true;
                }
            }
        }
        false
    }

    /// Resolve which ggml model file to use for `request`, returning an honest `ModelUnavailable` error if absent.
    pub fn resolve_model(&self, request: &TranscribeRequest) -> Result<PathBuf, MlError> {
        let want_multilingual = request
            .language
            .as_deref()
            .is_some_and(|l| !l.eq_ignore_ascii_case("en") && !l.is_empty());

        let chosen = request.model_path.clone().or_else(|| {
            if want_multilingual {
                self.multilingual_model_path
                    .clone()
                    .or_else(|| self.default_model_path.clone())
            } else {
                self.default_model_path
                    .clone()
                    .or_else(|| self.multilingual_model_path.clone())
            }
        });

        match chosen {
            Some(path) if path.is_file() => Ok(path),
            Some(path) => Err(MlError::ModelUnavailable(format!(
                "Whisper model file not found at {}. Put ggml-small.en.bin or ggml-small.bin in ~/.kino/models/ or set KINO_WHISPER_MODEL.",
                path.display()
            ))),
            None => Err(MlError::ModelUnavailable(
                "No Whisper model file found. Put ggml-small.en.bin (or ggml-small.bin for multilingual clips) in ~/.kino/models/, or set KINO_WHISPER_MODEL.".to_string()
            )),
        }
    }
}

/// Async `whisper-cli` speech transcriber (Metal-enabled via Homebrew `whisper.cpp`).
#[derive(Debug, Clone)]
pub struct WhisperCliTranscriber {
    config: WhisperCliConfig,
    slots: Arc<Semaphore>,
}

impl Default for WhisperCliTranscriber {
    fn default() -> Self {
        Self::new(WhisperCliConfig::discover())
    }
}

impl WhisperCliTranscriber {
    pub fn new(config: WhisperCliConfig) -> Self {
        Self {
            config,
            slots: Arc::new(Semaphore::new(MAX_WHISPER_RUNS)),
        }
    }

    pub fn config(&self) -> &WhisperCliConfig {
        &self.config
    }

    /// Build the exact CLI arguments for running `whisper-cli` over a batch of chunk WAV files.
    pub fn build_cli_args(
        model_path: &Path,
        language: &str,
        threads: usize,
        prompt: Option<&str>,
        extra_args: &[&str],
        files: &[PathBuf],
    ) -> Vec<String> {
        let mut args = vec![
            "-m".to_string(),
            model_path.to_string_lossy().into_owned(),
            "-l".to_string(),
            language.to_string(),
            "-ojf".to_string(),
            "-np".to_string(),
            "-nfa".to_string(),
            "-t".to_string(),
            threads.max(1).to_string(),
        ];
        if let Some(p) = prompt
            && !p.is_empty()
        {
            args.push("--prompt".to_string());
            args.push(p.to_string());
        }
        if let Some(dtw) = dtw_model_name(model_path) {
            args.push("--dtw".to_string());
            args.push(dtw);
        }
        for &arg in extra_args {
            args.push(arg.to_string());
        }
        for f in files {
            args.push(f.to_string_lossy().into_owned());
        }
        args
    }

    async fn run_whisper_cli(&self, args: &[String], timeout: Duration) -> Result<String, MlError> {
        let _permit = self
            .slots
            .acquire()
            .await
            .map_err(|_| MlError::Ml("whisper concurrency semaphore closed".to_string()))?;

        let mut cmd = Command::new(&self.config.binary_path);
        cmd.args(args);
        cmd.kill_on_drop(true);

        let fut = cmd.output();
        let output = match tokio::time::timeout(timeout, fut).await {
            Ok(Ok(out)) => out,
            Ok(Err(err)) if err.kind() == std::io::ErrorKind::NotFound => {
                return Err(MlError::ToolUnavailable(format!(
                    "whisper-cli was not found ({}). Install whisper.cpp (macOS: brew install whisper-cpp) or set KINO_WHISPER_CLI.",
                    self.config.binary_path.display()
                )));
            }
            Ok(Err(err)) => return Err(MlError::Io(err)),
            Err(_) => {
                return Err(MlError::Ml(format!(
                    "whisper-cli timed out after {} seconds.",
                    timeout.as_secs()
                )));
            }
        };

        let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
        if !output.status.success() {
            let tail: Vec<&str> = stderr.trim().lines().rev().take(2).collect();
            let msg = tail.into_iter().rev().collect::<Vec<_>>().join(" ");
            return Err(MlError::Ml(format!(
                "whisper-cli failed ({}): {}",
                output.status,
                if msg.is_empty() { "no message" } else { &msg }
            )));
        }
        Ok(stderr)
    }

    async fn decode_to_16khz_mono(&self, audio_path: &Path) -> Result<Vec<f32>, MlError> {
        if !audio_path.is_file() {
            return Err(MlError::Io(std::io::Error::new(
                std::io::ErrorKind::NotFound,
                format!("audio file not found: {}", audio_path.display()),
            )));
        }

        // Fast path: if already a 16 kHz mono PCM16/f32 WAV, decode directly without ffmpeg.
        if let Ok(bytes) = tokio::fs::read(audio_path).await
            && let Some(samples) = try_decode_16khz_mono_wav(&bytes)
        {
            return Ok(samples);
        }

        let output = Command::new(&self.config.ffmpeg_path)
            .args([
                "-hide_banner",
                "-nostdin",
                "-v",
                "error",
                "-i",
                &audio_path.to_string_lossy(),
                "-vn",
                "-ac",
                "1",
                "-ar",
                &SPEECH_SAMPLE_RATE.to_string(),
                "-f",
                "f32le",
                "pipe:1",
            ])
            .output()
            .await
            .map_err(|err| {
                if err.kind() == std::io::ErrorKind::NotFound {
                    MlError::ToolUnavailable(format!(
                        "ffmpeg was not found ({}) to decode {}.",
                        self.config.ffmpeg_path.display(),
                        audio_path.display()
                    ))
                } else {
                    MlError::Io(err)
                }
            })?;

        if !output.status.success() {
            let stderr = String::from_utf8_lossy(&output.stderr);
            return Err(MlError::Ml(format!(
                "ffmpeg failed to decode {}: {}",
                audio_path.display(),
                stderr.trim()
            )));
        }

        let raw = output.stdout;
        let mut samples = Vec::with_capacity(raw.len() / 4);
        for &chunk in raw.as_chunks::<4>().0 {
            samples.push(f32::from_le_bytes(chunk));
        }
        Ok(samples)
    }

    async fn run_chunks(
        &self,
        files: &[PathBuf],
        model_path: &Path,
        language: &str,
        threads: usize,
        prompt: &str,
        timeout: Duration,
    ) -> Result<Vec<Vec<RawWhisperWord>>, MlError> {
        if files.is_empty() {
            return Ok(Vec::new());
        }
        let args = Self::build_cli_args(model_path, language, threads, Some(prompt), &[], files);
        self.run_whisper_cli(&args, timeout).await?;

        let segment_words = is_no_space_language(language);
        let mut results = Vec::with_capacity(files.len());
        for file in files {
            let json_path = PathBuf::from(format!("{}.json", file.display()));
            let raw = tokio::fs::read_to_string(&json_path).await.map_err(|_| {
                MlError::Ml(
                    "whisper-cli wrote no transcript JSON (requires whisper.cpp 1.7 or newer)."
                        .to_string(),
                )
            })?;
            let parsed: Value = serde_json::from_str(&raw)?;
            results.push(words_from_whisper_json(&parsed, segment_words));
        }
        Ok(results)
    }

    /// Transcribe pre-decoded 16 kHz mono float samples through the full silence-chunked
    /// DTW + onset-snapping + loop-detection pipeline.
    pub async fn transcribe_samples(
        &self,
        samples: &[f32],
        request: &TranscribeRequest,
    ) -> Result<TranscriptResult, MlError> {
        if !self.config.binary_exists() {
            return Err(MlError::ToolUnavailable(format!(
                "whisper-cli was not found ({}). Install whisper.cpp (macOS: brew install whisper-cpp) or set KINO_WHISPER_CLI.",
                self.config.binary_path.display()
            )));
        }
        let model_path = self.config.resolve_model(request)?;
        let model_name = model_name_from_path(&model_path);
        let language = request
            .language
            .as_deref()
            .filter(|l| !l.trim().is_empty())
            .unwrap_or("en");
        let threads = request.threads.unwrap_or(self.config.default_threads);

        if samples.is_empty() {
            return Err(MlError::InvalidInput(
                "audio stream contains no samples".to_string(),
            ));
        }

        let sound = SoundEnvelope::from_samples(samples);
        if sound.duration < MIN_SPEECH_SECONDS {
            let dur = round_dp(sound.duration, 3);
            return Ok(TranscriptResult {
                version: TRANSCRIPT_VERSION,
                model: Some(model_name),
                language: Some(language.to_string()),
                language_p: None,
                duration_sec: Some(dur),
                tail_sec: Some(dur),
                text: String::new(),
                words: Vec::new(),
                names: request.names.clone(),
                english: Vec::new(),
                reheard: Vec::new(),
            });
        }

        let temp_dir = create_unique_temp_dir("kino-speech").await?;
        let run_result = self
            .run_pipeline_in_dir(
                samples,
                &sound,
                &temp_dir,
                &model_path,
                &model_name,
                language,
                threads,
                request,
            )
            .await;
        let _ = tokio::fs::remove_dir_all(&temp_dir).await;
        run_result
    }

    #[allow(clippy::too_many_arguments)]
    async fn run_pipeline_in_dir(
        &self,
        samples: &[f32],
        sound: &SoundEnvelope,
        temp_dir: &Path,
        model_path: &Path,
        model_name: &str,
        language: &str,
        threads: usize,
        request: &TranscribeRequest,
    ) -> Result<TranscriptResult, MlError> {
        if language != "en" {
            let parts = chunks(sound.duration, &sound.quiet, COARSE_CHUNKS);
            let mut files = Vec::with_capacity(parts.len());
            for (idx, part) in parts.iter().enumerate() {
                let file = temp_dir.join(format!("chunk-{idx}.wav"));
                tokio::fs::write(&file, clip_wav_bytes(samples, *part)).await?;
                files.push(file);
            }
            let prompt = whisper_prompt(&request.names, false);
            let lists = self
                .run_chunks(
                    &files,
                    model_path,
                    language,
                    threads,
                    &prompt,
                    request.timeout,
                )
                .await?;
            let heard: Vec<RawWhisperWord> = lists
                .into_iter()
                .zip(parts.iter())
                .flat_map(|(list, part)| {
                    list.into_iter().map(move |mut w| {
                        w.at += part.start;
                        w.own += part.start;
                        w.end += part.start;
                        w
                    })
                })
                .filter(|w| w.at < sound.duration)
                .collect();

            let snapped = said_to_end(snap_words(&heard, sound), &heard, language, sound.duration);
            let with_unc = with_unclear(snapped, sound);
            let (raw_words, tail) = with_cuts(&with_unc, &sound.db, sound.duration);
            let words = mark_loops(&raw_words);
            let full_text = words
                .iter()
                .map(|w| w.text.as_str())
                .collect::<Vec<_>>()
                .join(" ");

            return Ok(TranscriptResult {
                version: TRANSCRIPT_VERSION,
                model: Some(model_name.to_string()),
                language: Some(language.to_string()),
                language_p: None,
                duration_sec: Some(round_dp(sound.duration, 3)),
                tail_sec: Some(tail),
                text: full_text,
                words,
                names: request.names.clone(),
                english: Vec::new(),
                reheard: Vec::new(),
            });
        }

        // English pipeline: coarse + fine chunks side by side, then unsure sentence second listen.
        let coarse_parts = chunks(sound.duration, &sound.quiet, COARSE_CHUNKS);
        let fine_parts = chunks(sound.duration, &sound.quiet, FINE_CHUNKS);
        let mut coarse_files = Vec::with_capacity(coarse_parts.len());
        for (idx, part) in coarse_parts.iter().enumerate() {
            let file = temp_dir.join(format!("coarse-{idx}.wav"));
            tokio::fs::write(&file, clip_wav_bytes(samples, *part)).await?;
            coarse_files.push(file);
        }
        let mut fine_files = Vec::with_capacity(fine_parts.len());
        for (idx, part) in fine_parts.iter().enumerate() {
            let file = temp_dir.join(format!("fine-{idx}.wav"));
            tokio::fs::write(&file, clip_wav_bytes(samples, *part)).await?;
            fine_files.push(file);
        }

        let prompt = whisper_prompt(&request.names, true);
        let (coarse_lists, fine_lists) = tokio::try_join!(
            self.run_chunks(
                &coarse_files,
                model_path,
                language,
                threads,
                &prompt,
                request.timeout
            ),
            self.run_chunks(
                &fine_files,
                model_path,
                language,
                threads,
                &prompt,
                request.timeout
            ),
        )?;

        let coarse: Vec<RawWhisperWord> = coarse_lists
            .into_iter()
            .zip(coarse_parts.iter())
            .flat_map(|(list, part)| {
                list.into_iter().map(move |mut w| {
                    w.at += part.start;
                    w.own += part.start;
                    w.end += part.start;
                    w
                })
            })
            .filter(|w| w.at < sound.duration)
            .collect();

        let fine: Vec<Vec<RawWhisperWord>> = fine_lists
            .into_iter()
            .zip(fine_parts.iter())
            .map(|(list, part)| {
                list.into_iter()
                    .map(|mut w| {
                        w.at += part.start;
                        w.own += part.start;
                        w.end += part.start;
                        w
                    })
                    .filter(|w| w.at < sound.duration)
                    .collect()
            })
            .collect();

        let first_heard = merge_passes(&coarse, &fine, &fine_parts);
        let snapped_first = snap_words(&first_heard, sound);
        let sentences = unsure_sentences(&with_unclear(snapped_first, sound), sound.duration);

        let (final_heard, reheard) = if !sentences.is_empty() {
            let mut clips = Vec::with_capacity(sentences.len());
            for (idx, sentence) in sentences.iter().enumerate() {
                let file = temp_dir.join(format!("again-{idx}.wav"));
                tokio::fs::write(
                    &file,
                    clip_wav_bytes(
                        samples,
                        TimeSpan {
                            start: sentence.start,
                            end: sentence.end,
                        },
                    ),
                )
                .await?;
                clips.push(file);
            }
            let second_prompt = whisper_prompt(&request.names, false);
            let again_lists = self
                .run_chunks(
                    &clips,
                    model_path,
                    language,
                    threads,
                    &second_prompt,
                    request.timeout,
                )
                .await?;
            let placed_again: Vec<Vec<RawWhisperWord>> = again_lists
                .into_iter()
                .zip(sentences.iter())
                .map(|(list, s)| {
                    list.into_iter()
                        .map(|mut w| {
                            w.at += s.start;
                            w.own += s.start;
                            w.end += s.start;
                            w
                        })
                        .collect()
                })
                .collect();
            better_readings(&first_heard, &sentences, &placed_again)
        } else {
            (first_heard, Vec::new())
        };

        let snapped = snap_words(&final_heard, sound);
        let with_unc = with_unclear(snapped, sound);
        let (raw_words, tail) = with_cuts(&with_unc, &sound.db, sound.duration);
        let words = mark_loops(&raw_words);
        let full_text = words
            .iter()
            .map(|w| w.text.as_str())
            .collect::<Vec<_>>()
            .join(" ");

        Ok(TranscriptResult {
            version: TRANSCRIPT_VERSION,
            model: Some(model_name.to_string()),
            language: Some(language.to_string()),
            language_p: None,
            duration_sec: Some(round_dp(sound.duration, 3)),
            tail_sec: Some(tail),
            text: full_text,
            words,
            names: request.names.clone(),
            english: Vec::new(),
            reheard,
        })
    }
}

impl Transcriber for WhisperCliTranscriber {
    fn backend_name(&self) -> &'static str {
        "whisper-cli"
    }

    fn is_available(&self) -> bool {
        self.config.binary_exists()
            && (self
                .config
                .default_model_path
                .as_ref()
                .is_some_and(|p| p.is_file())
                || self
                    .config
                    .multilingual_model_path
                    .as_ref()
                    .is_some_and(|p| p.is_file()))
    }

    fn transcribe<'a>(&'a self, request: &'a TranscribeRequest) -> TranscribeFuture<'a> {
        Box::pin(async move {
            let samples = self.decode_to_16khz_mono(&request.audio_path).await?;
            self.transcribe_samples(&samples, request).await
        })
    }
}

/// Fast-path reader for 16 kHz mono PCM16 or IEEE-float WAV files (avoids spawning `ffmpeg`).
fn try_decode_16khz_mono_wav(bytes: &[u8]) -> Option<Vec<f32>> {
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return None;
    }
    let mut offset = 12usize;
    let mut format: Option<u16> = None;
    let mut channels: Option<u16> = None;
    let mut sample_rate: Option<u32> = None;
    let mut bits_per_sample: Option<u16> = None;
    let mut data_slice: Option<&[u8]> = None;

    while offset + 8 <= bytes.len() {
        let id = &bytes[offset..offset + 4];
        let size = u32::from_le_bytes([
            bytes[offset + 4],
            bytes[offset + 5],
            bytes[offset + 6],
            bytes[offset + 7],
        ]) as usize;
        offset += 8;
        if offset + size > bytes.len() {
            return None;
        }
        if id == b"fmt " && size >= 16 {
            format = Some(u16::from_le_bytes([bytes[offset], bytes[offset + 1]]));
            channels = Some(u16::from_le_bytes([bytes[offset + 2], bytes[offset + 3]]));
            sample_rate = Some(u32::from_le_bytes([
                bytes[offset + 4],
                bytes[offset + 5],
                bytes[offset + 6],
                bytes[offset + 7],
            ]));
            bits_per_sample = Some(u16::from_le_bytes([bytes[offset + 14], bytes[offset + 15]]));
        } else if id == b"data" {
            data_slice = Some(&bytes[offset..offset + size]);
        }
        offset += size + (size % 2);
    }

    if channels != Some(1) || sample_rate != Some(SPEECH_SAMPLE_RATE) {
        return None;
    }
    let data = data_slice?;
    match (format, bits_per_sample) {
        (Some(1), Some(16)) => Some(
            data.as_chunks::<2>()
                .0
                .iter()
                .map(|&c| i16::from_le_bytes(c) as f32 / 32768.0)
                .collect(),
        ),
        (Some(3), Some(32)) => Some(
            data.as_chunks::<4>()
                .0
                .iter()
                .map(|&c| f32::from_le_bytes(c))
                .collect(),
        ),
        _ => None,
    }
}

async fn create_unique_temp_dir(prefix: &str) -> Result<PathBuf, MlError> {
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let pid = std::process::id();
    let dir = std::env::temp_dir().join(format!("{prefix}-{pid}-{nanos}"));
    tokio::fs::create_dir_all(&dir).await?;
    Ok(dir)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parses_whisper_ojf_json_with_dtw_brackets_and_special_tokens() {
        let sample_json = json!({
            "transcription": [
                {
                    "offsets": { "from": 0, "to": 2400 },
                    "text": " Hello world! [Music] Zuri's",
                    "tokens": [
                        { "text": "[_BEG_]", "offsets": { "from": 0, "to": 0 }, "p": 0.99, "t_dtw": -1 },
                        { "text": " Hello", "offsets": { "from": 100, "to": 500 }, "p": 0.95, "t_dtw": 24 },
                        { "text": " world", "offsets": { "from": 550, "to": 900 }, "p": 0.92, "t_dtw": 68 },
                        { "text": "!", "offsets": { "from": 900, "to": 950 }, "p": 0.98, "t_dtw": -1 },
                        { "text": " [", "offsets": { "from": 1000, "to": 1050 }, "p": 0.80, "t_dtw": 100 },
                        { "text": "Music", "offsets": { "from": 1050, "to": 1400 }, "p": 0.85, "t_dtw": 115 },
                        { "text": "]", "offsets": { "from": 1400, "to": 1450 }, "p": 0.90, "t_dtw": -1 },
                        { "text": " Zu", "offsets": { "from": 1500, "to": 1700 }, "p": 0.88, "t_dtw": 160 },
                        { "text": "ri", "offsets": { "from": 1700, "to": 1900 }, "p": 0.72, "t_dtw": -1 },
                        { "text": "'s", "offsets": { "from": 1900, "to": 2000 }, "p": 0.91, "t_dtw": -1 },
                        { "text": "<|endoftext|>", "offsets": { "from": 2000, "to": 2000 }, "p": 1.0, "t_dtw": -1 }
                    ]
                }
            ]
        });

        let words = words_from_whisper_json(&sample_json, false);
        assert_eq!(words.len(), 4);
        assert_eq!(words[0].text, "Hello");
        assert!(words[0].dtw);
        assert!((words[0].at - 0.24).abs() < 1e-6);
        assert_eq!(words[1].text, "world!");
        assert!((words[1].at - 0.68).abs() < 1e-6);
        assert_eq!(words[2].text, "[Music]");
        assert!((words[2].at - 1.15).abs() < 1e-6);
        assert_eq!(words[3].text, "Zuri's");
        // Non-segment mode takes min token probability across subword pieces.
        assert!((words[3].p - 0.72).abs() < 1e-6);
    }

    #[test]
    fn silence_chunking_and_onset_snapping_align_words_to_audio() {
        // Synthesize 7 seconds at 16 kHz:
        // 0.0-0.5 quiet, 0.5-1.5 speech burst 1, 1.5-2.2 quiet, 2.2-3.5 burst 2,
        // 3.5-4.3 quiet, 4.3-6.5 burst 3, 6.5-7.0 quiet.
        let total = 7 * SPEECH_SAMPLE_RATE as usize;
        let mut samples = vec![0.0005_f32; total];
        let mut fill_tone = |start_s: f64, end_s: f64| {
            let a = (start_s * SPEECH_SAMPLE_RATE as f64) as usize;
            let b = (end_s * SPEECH_SAMPLE_RATE as f64) as usize;
            for (idx, s) in samples[a..b].iter_mut().enumerate() {
                *s = (2.0 * std::f32::consts::PI * 300.0 * idx as f32 / SPEECH_SAMPLE_RATE as f32)
                    .sin()
                    * 0.4;
            }
        };
        fill_tone(0.5, 1.5);
        fill_tone(2.2, 3.5);
        fill_tone(4.3, 6.5);

        let env = SoundEnvelope::from_samples(&samples);
        assert!(env.quiet.len() >= 3);

        let fine = chunks(env.duration, &env.quiet, FINE_CHUNKS);
        assert!(
            fine.len() >= 2,
            "expected multiple chunks split at silences, got {fine:?}"
        );
        // First chunk should skip leading silence and start ~0.1 s before speech at 0.5 s.
        assert!((fine[0].start - 0.4).abs() < 0.05, "fine[0]={:?}", fine[0]);

        // Whisper DTW word at 0.66 s shifts by -0.14 s to 0.52 s, then snaps to exact onset at 0.50 s!
        let raw_words = vec![
            RawWhisperWord {
                text: "Hello".to_string(),
                at: 0.66,
                dtw: true,
                own: 0.52,
                end: 1.4,
                p: 0.94,
            },
            RawWhisperWord {
                text: "kino".to_string(),
                at: 2.38,
                dtw: true,
                own: 2.25,
                end: 3.4,
                p: 0.91,
            },
        ];

        let snapped = snap_words(&raw_words, &env);
        assert!(
            (snapped[0].start - 0.50).abs() <= 0.03,
            "snapped[0]={:?}",
            snapped[0]
        );
        assert!(
            (snapped[0].end - 1.50).abs() <= 0.03,
            "snapped[0]={:?}",
            snapped[0]
        );
        assert!(
            (snapped[1].start - 2.20).abs() <= 0.03,
            "snapped[1]={:?}",
            snapped[1]
        );

        // Uncovered loud burst 3 (4.3-6.5 s) becomes an `(unclear)` entry.
        let with_unc = with_unclear(snapped, &env);
        assert_eq!(with_unc.len(), 3);
        assert!(with_unc[2].unclear);
        assert_eq!(with_unc[2].text, "(unclear)");

        let (final_words, tail) = with_cuts(&with_unc, &env.db, env.duration);
        assert_eq!(final_words.len(), 3);
        assert!(final_words[0].cut_sec.unwrap() <= final_words[0].start_sec);
        assert!(tail >= final_words[2].end_sec);

        // Verify conversion to kino_audio_plan::speech::Transcript.
        let result = TranscriptResult {
            version: TRANSCRIPT_VERSION,
            model: Some("small.en".to_string()),
            language: Some("en".to_string()),
            language_p: None,
            duration_sec: Some(env.duration),
            tail_sec: Some(tail),
            text: "Hello kino (unclear)".to_string(),
            words: final_words,
            names: vec!["kino".to_string()],
            english: Vec::new(),
            reheard: Vec::new(),
        };
        let plan_transcript = result.to_audio_plan_transcript();
        assert_eq!(plan_transcript.words.len(), 3);
        assert_eq!(plan_transcript.words[0].text, "Hello");
        assert!(plan_transcript.words[2].unclear);
        assert_eq!(plan_transcript.model.as_deref(), Some("small.en"));
    }

    #[test]
    fn name_hint_extracts_proper_names_and_skips_code_and_title_case() {
        let texts = [
            "We built Zuri to guide Zuri's user with LiDAR and GPU compute.",
            "Set BRAIN_URL or os.getenv before running.",
            "Find Your Closest Bakery Today",
            "ALL CAPS SHOUTED BANNER TEXT",
        ];
        let names = names_in(&texts);
        assert!(names.contains(&"Zuri".to_string()), "names={names:?}");
        assert!(names.contains(&"LiDAR".to_string()), "names={names:?}");
        assert!(names.contains(&"GPU".to_string()), "names={names:?}");
        assert!(!names.contains(&"BRAIN".to_string()));
        assert!(!names.contains(&"Bakery".to_string()));
        assert!(!names.contains(&"SHOUTED".to_string()));

        let prompt = whisper_prompt(&names, true);
        assert!(prompt.starts_with(VERBATIM_PROMPT));
        assert!(prompt.contains("Zuri"));
    }

    #[test]
    fn mark_loops_flags_whisper_hallucination_repetitions() {
        let words: Vec<TranscriptWord> = (0..5)
            .map(|i| TranscriptWord {
                text: "Yeah.".to_string(),
                start_sec: i as f64 * 0.1,
                end_sec: i as f64 * 0.1 + 0.08,
                confidence: Some(0.55),
                cut_sec: Some(i as f64 * 0.1),
                unclear: false,
                heard: None,
            })
            .collect();
        let marked = mark_loops(&words);
        assert_eq!(marked.len(), 5);
        assert!(marked.iter().all(|w| w.unclear && w.text == "(unclear)"));
        assert_eq!(marked[0].heard.as_deref(), Some("Yeah."));
    }

    #[test]
    fn dtw_name_extraction_and_honest_missing_tool_or_model_errors() {
        assert_eq!(
            dtw_model_name(Path::new("/tmp/ggml-small.en.bin")).as_deref(),
            Some("small.en")
        );
        assert_eq!(
            dtw_model_name(Path::new("/tmp/ggml-small.bin")).as_deref(),
            Some("small")
        );
        assert_eq!(
            dtw_model_name(Path::new("/tmp/ggml-large-v3.bin")).as_deref(),
            Some("large-v3")
        );

        let missing_cfg = WhisperCliConfig {
            binary_path: PathBuf::from("/nonexistent/whisper-cli"),
            default_model_path: Some(PathBuf::from("/nonexistent/ggml-small.en.bin")),
            multilingual_model_path: None,
            ffmpeg_path: PathBuf::from("ffmpeg"),
            default_threads: 4,
        };
        let transcriber = WhisperCliTranscriber::new(missing_cfg);
        assert!(!transcriber.is_available());

        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let samples = vec![0.0_f32; SPEECH_SAMPLE_RATE as usize];
        let req = TranscribeRequest::new("/nonexistent/audio.wav");
        let err = rt
            .block_on(transcriber.transcribe_samples(&samples, &req))
            .unwrap_err();
        assert!(matches!(err, MlError::ToolUnavailable(_)));

        // Missing model error when binary exists (e.g., /usr/bin/true).
        let model_missing_cfg = WhisperCliConfig {
            binary_path: PathBuf::from("/usr/bin/true"),
            default_model_path: Some(PathBuf::from("/nonexistent/ggml-small.en.bin")),
            multilingual_model_path: None,
            ffmpeg_path: PathBuf::from("ffmpeg"),
            default_threads: 4,
        };
        let transcriber2 = WhisperCliTranscriber::new(model_missing_cfg);
        let err2 = rt
            .block_on(transcriber2.transcribe_samples(&samples, &req))
            .unwrap_err();
        assert!(matches!(err2, MlError::ModelUnavailable(_)));
    }
}
