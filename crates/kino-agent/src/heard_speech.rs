//! What check hears in each scene (the original's `heardSpeech`): every heard audio or video
//! layer with its kept transcript and its loudness from the kept waveform peaks (`<file>.peaks`),
//! so the speech and sound rules (speech_cut, music_hard_stop, end_on_fade) judge real levels.
//!
//! Only what is kept is read: check never transcribes, and a full check makes missing peaks
//! before (`audio_peaks::fill_scene_peaks`). Each file is read once per call.

use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::path::Path;

use kino_audio::AudioPeaksSidecar;
use kino_quality::{AudioLoudnessData, SpeechEntry};
use kino_schema::{Document, LayerType, Scene};
use serde_json::Value;

use crate::AgentService;

/// Words in a layer's name that make it music (the original's `MUSIC_NAME`).
const MUSIC_WORDS: [&str; 5] = ["music", "song", "soundtrack", "bgm", "instrumental"];
/// The short-term level is the root mean square of the peaks over this long (`loudness.js`).
const SHORT_TERM: f64 = 0.05;

/// The heard layers of each scene, by scene id.
pub(crate) fn scene_speech(
    svc: &AgentService,
    doc: &Document,
    brief: Option<&Value>,
    scenes: &[&Scene],
) -> BTreeMap<String, Vec<SpeechEntry>> {
    // Each file's facts once per call, however many layers play it.
    let mut files: HashMap<String, FileFacts> = HashMap::new();
    let mut out = BTreeMap::new();
    for scene in scenes {
        let mut list = Vec::new();
        for layer in scene.layers.iter().filter(|layer| heard(layer)) {
            let Some(file) = crate::audio_measure::library_file(svc, layer) else {
                continue;
            };
            let facts = files
                .entry(layer.src.clone())
                .or_insert_with(|| FileFacts::read(&file));
            let music = music_name(&layer.name) || facts.music;
            let transcript = if music {
                None
            } else {
                crate::transcripts::saved(&file, doc, brief, &layer.src, false)
            };
            list.push(SpeechEntry {
                layer_id: layer.id.clone(),
                src: layer.src.clone(),
                music,
                missing: (!music && transcript.is_none())
                    .then(|| "not transcribed yet".to_string()),
                transcript,
                loudness: facts.loudness.clone(),
                levels: None,
                change: None,
            });
        }
        if !list.is_empty() {
            out.insert(scene.id.clone(), list);
        }
    }
    out
}

/// A stamp of what each entry knows, so a transcript or peaks kept later change the check's key
/// (the original's `speechStamp`).
pub(crate) fn stamp(speech: &BTreeMap<String, Vec<SpeechEntry>>, hasher: &mut impl Hasher) {
    for (scene, list) in speech {
        scene.hash(hasher);
        for entry in list {
            entry.layer_id.hash(hasher);
            entry.music.hash(hasher);
            entry
                .transcript
                .as_ref()
                .map(|t| (t.model.clone(), t.words.len()))
                .hash(hasher);
            entry
                .loudness
                .as_ref()
                .map(|l| (l.duration.to_bits(), l.db.len()))
                .hash(hasher);
        }
    }
}

/// An audio or video layer with a file that is heard: volume over 0, or a volume animation.
fn heard(layer: &kino_schema::Layer) -> bool {
    matches!(layer.layer_type, LayerType::Audio | LayerType::Video)
        && !layer.src.is_empty()
        && (layer.volume > 0.0
            || layer
                .animations
                .iter()
                .any(|a| kino_audio_plan::common::anim_to_volume(a).is_some()))
}

fn music_name(name: &str) -> bool {
    name.split(|c: char| !c.is_alphanumeric()).any(|word| {
        MUSIC_WORDS
            .iter()
            .any(|music| word.eq_ignore_ascii_case(music))
    })
}

struct FileFacts {
    music: bool,
    loudness: Option<AudioLoudnessData>,
}

impl FileFacts {
    fn read(file: &Path) -> Self {
        Self {
            music: crate::timeline_ops::music_beats(file).is_some(),
            loudness: crate::audio_peaks::kept_peaks(file).and_then(|peaks| loudness_of(&peaks)),
        }
    }
}

/// The short-term level in dB at each peak: the root mean square of the peaks over 50 ms, as the
/// original's `soundLevels` (the peaks are scaled to the file's loudest, so 0 dB is its loudest).
pub(crate) fn loudness_of(peaks: &AudioPeaksSidecar) -> Option<AudioLoudnessData> {
    let step = peaks.seconds_per_peak;
    if !peaks.available || peaks.peaks.is_empty() || step <= 0.0 {
        return None;
    }
    let half = (SHORT_TERM / step / 2.0).round().max(0.0) as usize;
    let last = peaks.peaks.len() - 1;
    let db = (0..peaks.peaks.len())
        .map(|index| {
            let window = &peaks.peaks[index.saturating_sub(half)..=(index + half).min(last)];
            let sum: f64 = window.iter().map(|p| f64::from(*p) * f64::from(*p)).sum();
            10.0 * (sum / window.len() as f64).max(1e-10).log10()
        })
        .collect();
    Some(AudioLoudnessData {
        duration: if peaks.duration > 0.0 {
            peaks.duration
        } else {
            peaks.peaks.len() as f64 * step
        },
        step,
        db,
        available: true,
    })
}
