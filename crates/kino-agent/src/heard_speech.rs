//! What check hears in each scene (the original's `heardSpeech`): every heard audio or video
//! layer with its kept transcript, its loudness from the kept waveform peaks (`<file>.peaks`),
//! its loudness in LUFS (`<file>.lufs`) and, for a song with a saved shape (`<file>.song`), the
//! loudest change the scene plays, so the speech and sound rules (speech_cut, music_hard_stop,
//! end_on_fade, voice_under_bed, bed_jump, voice_level_spread) judge real levels.
//!
//! Only what is kept is read: check never transcribes, and a full check makes missing peaks and
//! curves before (`audio_peaks::fill_scene_peaks`, [`measure_scene_levels`]). Each file's facts
//! are kept between calls while the file and its sidecars are unchanged.

use std::collections::{BTreeMap, HashMap};
use std::hash::{Hash, Hasher};
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use kino_audio::AudioPeaksSidecar;
use kino_audio_plan::beats::SongSection;
use kino_audio_plan::common::is_music_layer;
use kino_quality::{AudioLevelsData, AudioLoudnessData, SongBandHits, SongChange, SpeechEntry};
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
    let mut files: HashMap<String, Arc<FileFacts>> = HashMap::new();
    let mut out = BTreeMap::new();
    for scene in scenes {
        let mut list = Vec::new();
        for layer in scene.layers.iter().filter(|layer| heard(layer)) {
            let Some(file) = crate::audio_measure::library_file(svc, layer) else {
                continue;
            };
            let facts = files
                .entry(layer.src.clone())
                .or_insert_with(|| FileFacts::of(&file));
            let music = music_name(&layer.name) || facts.music;
            let transcript = if music {
                None
            } else {
                crate::transcripts::saved(&file, doc, brief, &layer.src, true)
            };
            // Through every layer that plays the song's file, so a song cut into pieces has the
            // change it plays.
            let change = facts
                .sections
                .as_deref()
                .filter(|_| music)
                .and_then(|sections| {
                    kino_audio_plan::music::loudest_played(scene, &layer.src, sections)
                })
                .map(|(time, kind)| SongChange { time, kind });
            list.push(SpeechEntry {
                layer_id: layer.id.clone(),
                src: layer.src.clone(),
                music,
                missing: (!music && transcript.is_none())
                    .then(|| "not transcribed yet".to_string()),
                transcript,
                loudness: facts.loudness.clone(),
                levels: facts.levels.clone(),
                change,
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
            entry
                .levels
                .as_ref()
                .map(|l| (l.duration.to_bits(), l.lufs.len()))
                .hash(hasher);
            entry
                .change
                .as_ref()
                .map(|c| (c.time.to_bits(), c.kind.as_str()))
                .hash(hasher);
        }
    }
}

/// Saved band-onset hits (`<file>.bands`) for each music layer of each scene, by scene id and
/// layer id (the original's `songBands`). Strictly read-only from the bounded `FileFacts` cache.
pub(crate) fn scene_song_bands(
    svc: &AgentService,
    scenes: &[&Scene],
    speech: &BTreeMap<String, Vec<SpeechEntry>>,
) -> BTreeMap<String, BTreeMap<String, SongBandHits>> {
    let mut files: HashMap<String, Arc<FileFacts>> = HashMap::new();
    let mut out = BTreeMap::new();
    for scene in scenes {
        let entries = speech.get(&scene.id);
        let mut by_layer = BTreeMap::new();
        for layer in &scene.layers {
            if layer.layer_type != LayerType::Audio || layer.src.is_empty() {
                continue;
            }
            let Some(file) = crate::audio_measure::library_file(svc, layer) else {
                continue;
            };
            let facts = files
                .entry(layer.src.clone())
                .or_insert_with(|| FileFacts::of(&file));
            let entry = entries.and_then(|list| list.iter().find(|e| e.layer_id == layer.id));
            let is_music = entry
                .map(|e| e.music)
                .unwrap_or_else(|| music_name(&layer.name) || facts.music);
            let has_words = entry
                .and_then(|e| e.transcript.as_ref())
                .is_some_and(|t| !t.words.is_empty());
            if !is_music_layer(layer, scene, Some(is_music), has_words) {
                continue;
            }
            if let Some(bands) = &facts.bands {
                by_layer.insert(layer.id.clone(), bands.clone());
            }
        }
        if !by_layer.is_empty() {
            out.insert(scene.id.clone(), by_layer);
        }
    }
    out
}

/// A stamp of what each music layer's band hits hold, so a `.bands` sidecar saved later changes
/// the check's key.
pub(crate) fn stamp_bands(
    song_bands: &BTreeMap<String, BTreeMap<String, SongBandHits>>,
    hasher: &mut impl Hasher,
) {
    for (scene, layers) in song_bands {
        scene.hash(hasher);
        for (layer_id, bands) in layers {
            layer_id.hash(hasher);
            bands.rate.to_bits().hash(hasher);
            (
                bands.low.len(),
                bands.mid.len(),
                bands.high.len(),
                bands.hits.len(),
            )
                .hash(hasher);
        }
    }
}

/// A full listening check measures missing `<file>.bands` sidecars for music layers (one decode a
/// file, kept beside the file so every later check reads it without decoding). A file that could
/// not be measured waits 10 minutes before another try.
pub(crate) async fn measure_scene_bands(
    svc: &AgentService,
    scenes: &[&Scene],
    speech: &BTreeMap<String, Vec<SpeechEntry>>,
) {
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    for scene in scenes {
        let entries = speech.get(&scene.id);
        for layer in &scene.layers {
            if layer.layer_type != LayerType::Audio || layer.src.is_empty() || !heard(layer) {
                continue;
            }
            let Some(file) = crate::audio_measure::library_file(svc, layer) else {
                continue;
            };
            if files.contains(&file) {
                continue;
            }
            let entry = entries.and_then(|list| list.iter().find(|e| e.layer_id == layer.id));
            let is_music = entry.map(|e| e.music).unwrap_or_else(|| {
                music_name(&layer.name) || crate::timeline_ops::music_beats(&file).is_some()
            });
            let has_words = entry
                .and_then(|e| e.transcript.as_ref())
                .is_some_and(|t| !t.words.is_empty());
            if !is_music_layer(layer, scene, Some(is_music), has_words) {
                continue;
            }
            if kept_bands(&file).is_none() && !failed_bands_lately(&file) {
                files.push(file);
            }
        }
    }
    if files.is_empty() {
        return;
    }
    let _ = tokio::task::spawn_blocking(move || {
        for file in files {
            if measure_bands_file(&file).is_err() {
                note_failed_bands(file);
            }
        }
    })
    .await;
}

/// Files whose band hits could not be measured and when: at most 512, oldest out.
static FAILED_BANDS: Mutex<Vec<(std::path::PathBuf, Instant)>> = Mutex::new(Vec::new());

fn failed_bands_lately(file: &Path) -> bool {
    FAILED_BANDS.lock().is_ok_and(|failed| {
        failed
            .iter()
            .any(|(path, at)| path == file && at.elapsed() < FAILED_RETRY)
    })
}

fn note_failed_bands(file: std::path::PathBuf) {
    if let Ok(mut failed) = FAILED_BANDS.lock() {
        failed.retain(|(path, _)| *path != file);
        if failed.len() >= 512 {
            failed.remove(0);
        }
        failed.push((file, Instant::now()));
    }
}

fn file_stamp_string(file: &Path) -> Option<String> {
    let meta = std::fs::metadata(file).ok()?;
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|dur| dur.as_millis() as u64)
        .unwrap_or(0);
    Some(format!("{}:{mtime_ms}", meta.len()))
}

fn stamp_matches(file: &Path, saved_stamp: &str) -> bool {
    let Ok(meta) = std::fs::metadata(file) else {
        return false;
    };
    let mtime_ms = meta
        .modified()
        .ok()
        .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
        .map(|dur| dur.as_millis() as u64)
        .unwrap_or(0);
    saved_stamp
        .split_once(':')
        .and_then(|(sz, ms)| Some((sz.parse::<u64>().ok()?, ms.parse::<u64>().ok()?)))
        .is_some_and(|(sz, ms)| sz == meta.len() && ms.abs_diff(mtime_ms) <= 2)
}

/// Read a saved `<file>.bands` sidecar (version 3), returning `None` if missing, old, or stale.
pub(crate) fn kept_bands(file: &Path) -> Option<SongBandHits> {
    let path = crate::audio_measure::sidecar(file, ".bands");
    let bytes = std::fs::read(&path).ok()?;
    let raw: Value = serde_json::from_slice(&bytes).ok()?;
    if raw.get("version").and_then(Value::as_u64)
        != Some(u64::from(kino_audio::AUDIO_LEVELS_VERSION))
    {
        return None;
    }
    if let Some(saved_stamp) = raw.get("stamp").and_then(Value::as_str)
        && !stamp_matches(file, saved_stamp)
    {
        return None;
    }
    let rate = raw
        .get("rate")
        .and_then(Value::as_f64)
        .filter(|r| r.is_finite() && *r > 0.0)
        .unwrap_or(kino_audio::LEVELS_PER_SECOND as f64);
    let hits = raw.get("hits")?.as_object()?;
    let read_vec = |key: &str| -> Vec<f64> {
        hits.get(key)
            .and_then(Value::as_array)
            .map(|arr| {
                arr.iter()
                    .map(|v| v.as_f64().filter(|n| n.is_finite()).unwrap_or(0.0))
                    .collect()
            })
            .unwrap_or_default()
    };
    let low = read_vec("low");
    let mid = read_vec("mid");
    let high = read_vec("high");
    if low.is_empty() && mid.is_empty() && high.is_empty() {
        return None;
    }
    Some(SongBandHits {
        hits: Vec::new(),
        rate,
        low,
        mid,
        high,
    })
}

fn measure_bands_file(file: &Path) -> Result<(), String> {
    const BANDS_SAMPLE_RATE: u32 = 22_050;
    let samples = crate::audio_measure::decode_mono_at(file, BANDS_SAMPLE_RATE)?;
    let bands = kino_audio::extract_audio_bands_mono(
        &samples,
        BANDS_SAMPLE_RATE,
        kino_audio::LEVELS_PER_SECOND,
    );
    let mut value = serde_json::to_value(&bands).map_err(|e| e.to_string())?;
    if let (Some(map), Some(stamp)) = (value.as_object_mut(), file_stamp_string(file)) {
        map.insert("stamp".to_string(), Value::String(stamp));
    }
    crate::audio_measure::keep(file, ".bands", &value);
    Ok(())
}

/// A full check measures the loudness curve (`<file>.lufs`) of each heard file of the checked
/// scenes that has none kept (`loudnessCurves.get`), one file at a time off the call's thread. A
/// file that could not be measured waits 10 minutes before another try.
pub(crate) async fn measure_scene_levels(svc: &AgentService, scenes: &[&Scene]) {
    let mut files: Vec<std::path::PathBuf> = Vec::new();
    for layer in scenes
        .iter()
        .flat_map(|scene| &scene.layers)
        .filter(|layer| heard(layer))
    {
        if let Some(file) = crate::audio_measure::library_file(svc, layer)
            && !files.contains(&file)
            && crate::speech_measure::kept_loudness_curve(&file).is_none()
            && !failed_lately(&file)
        {
            files.push(file);
        }
    }
    if files.is_empty() {
        return;
    }
    let _ = tokio::task::spawn_blocking(move || {
        for file in files {
            if crate::speech_measure::loudness_curve(&file).is_err() {
                note_failed(file);
            }
        }
    })
    .await;
}

/// Files whose loudness could not be measured and when: at most 512, oldest out.
static FAILED: Mutex<Vec<(std::path::PathBuf, Instant)>> = Mutex::new(Vec::new());
const FAILED_RETRY: Duration = Duration::from_secs(600);

fn failed_lately(file: &Path) -> bool {
    FAILED.lock().is_ok_and(|failed| {
        failed
            .iter()
            .any(|(path, at)| path == file && at.elapsed() < FAILED_RETRY)
    })
}

fn note_failed(file: std::path::PathBuf) {
    if let Ok(mut failed) = FAILED.lock() {
        failed.retain(|(path, _)| *path != file);
        if failed.len() >= 512 {
            failed.remove(0);
        }
        failed.push((file, Instant::now()));
    }
}

/// An audio or video layer with a file that is heard: volume over 0, or a volume animation.
pub(crate) fn heard(layer: &kino_schema::Layer) -> bool {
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

/// What check reads of one sound file, all from its kept sidecars.
struct FileFacts {
    music: bool,
    loudness: Option<AudioLoudnessData>,
    /// The loudness in LUFS every 0.1 s (`<file>.lufs`), for the measured sound rules.
    levels: Option<AudioLevelsData>,
    /// The saved song shape's sections (`<file>.song`, never a new measure).
    sections: Option<Vec<SongSection>>,
    /// The saved multi-band onset hits (`<file>.bands`, never a new measure).
    bands: Option<SongBandHits>,
}

/// The sidecars a file's facts are read from: a change to any (or to the file) reads them again.
const SIDECARS: [&str; 6] = [".peaks", ".lufs", ".song", ".beats", ".bands", ".json"];
/// Files whose facts are kept between calls; past it the oldest goes.
const FACTS_KEPT: usize = 128;

/// The size and modified time of the file and each sidecar (zero when missing).
type Stamp = [(u64, u128); SIDECARS.len() + 1];

/// Kept file facts by path, with their stamp and when last used.
static FACTS: Mutex<Vec<(std::path::PathBuf, Stamp, Arc<FileFacts>)>> = Mutex::new(Vec::new());

fn stamp_of(file: &Path) -> Stamp {
    let one = |path: &Path| {
        std::fs::metadata(path).map_or((0, 0), |meta| {
            let modified = meta
                .modified()
                .ok()
                .and_then(|time| time.duration_since(std::time::UNIX_EPOCH).ok())
                .map_or(0, |time| time.as_nanos());
            (meta.len(), modified)
        })
    };
    let mut stamp = [(0, 0); SIDECARS.len() + 1];
    stamp[0] = one(file);
    for (index, suffix) in SIDECARS.iter().enumerate() {
        stamp[index + 1] = one(Path::new(&format!("{}{suffix}", file.display())));
    }
    stamp
}

impl FileFacts {
    /// The file's facts, read once and kept while the file and its sidecars are unchanged (keyed
    /// by their sizes and modified times), so status, look and review read no sidecar twice.
    fn of(file: &Path) -> Arc<Self> {
        let stamp = stamp_of(file);
        if let Ok(mut kept) = FACTS.lock()
            && let Some(index) = kept.iter().position(|(path, _, _)| path == file)
        {
            let entry = kept.remove(index);
            if entry.1 == stamp {
                let facts = Arc::clone(&entry.2);
                kept.push(entry);
                return facts;
            }
        }
        let facts = Arc::new(Self::read(file));
        if let Ok(mut kept) = FACTS.lock() {
            kept.retain(|(path, _, _)| path != file);
            if kept.len() >= FACTS_KEPT {
                kept.remove(0);
            }
            kept.push((file.to_path_buf(), stamp, Arc::clone(&facts)));
        }
        facts
    }

    fn read(file: &Path) -> Self {
        Self {
            music: crate::timeline_ops::music_beats(file).is_some(),
            loudness: crate::audio_peaks::kept_peaks(file).and_then(|peaks| loudness_of(&peaks)),
            levels: crate::speech_measure::kept_loudness_curve(file)
                .and_then(|curve| levels_of(&curve)),
            sections: crate::timeline_ops::saved_song_shape(file)
                .and_then(|shape| serde_json::from_value(shape["sections"].clone()).ok()),
            bands: kept_bands(file),
        }
    }
}

/// The kept curve as the sound rules read it: a quiet step (null, under -70 LUFS) is not a number.
fn levels_of(curve: &Value) -> Option<AudioLevelsData> {
    let step = curve["step"].as_f64().filter(|s| *s > 0.0)?;
    let lufs: Vec<f64> = curve["momentary"]
        .as_array()?
        .iter()
        .map(|value| value.as_f64().unwrap_or(f64::NAN))
        .collect();
    Some(AudioLevelsData {
        duration: curve["duration"]
            .as_f64()
            .unwrap_or(lufs.len() as f64 * step),
        step,
        lufs,
        integrated: None,
    })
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
