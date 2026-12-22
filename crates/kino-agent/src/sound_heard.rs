//! Local audio feature and CLAP classification cache for short user sound effects used by
//! `place_sounds`. Library sounds carry a stored record;
//! a file with none gets measured facts (`sound_features`, `classify_effect`), CLAP's three nearest
//! labels when the local CLAP model is installed (only its audio half loads: the labels' text
//! vectors ship in `sound-label-vectors.json`), and the family those make. Nothing leaves the Mac.
//!
//! The same loaded model embeds a found sound effect's sounding stretch and a sounds search's words
//! (`clap_audio`, `clap_text`, for inspire's `sounds <n>` ranking in sound_rank.rs).
//!
//! One hearing at a time (the shared whisper and hearing lock), on a low-priority thread, given up
//! after `HEAR_TIMEOUT`. Each answer is kept by the file's path, size and modified time, in
//! memory and in `cache/sound-heard.json`, `SOUND_HEARD_LIMIT` answers at most (the oldest goes
//! first), so a sound heard before is described at once, also after kino was closed.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

use kino_audio_plan::sfx::{
    HeardRecord, SOUND_LABELS, classify_effect, facts_of, sound_family, sound_features,
};
use kino_ml::embeddings::{CLAP_MODEL, ClapEmbedder, ClapModelPaths, decode_vector, dot};
use kino_ml::onnx::OnnxRuntimeManager;
use kino_ml::transcribe::WhisperModelSpec;
use serde_json::Value;

use crate::local_models::LocalModel;

/// A file this long or longer is music or a voice, not an effect: it is not heard here.
pub(crate) const HEARD_MAX_SECONDS: f64 = 10.0;
const SOUND_HEARD_LIMIT: usize = 512;
/// A longer sound is heard in this many stretches at most.
const WINDOWS: usize = 3;
/// The decode rate of a heard file (`decode(file, {sampleRate: 44100})`).
const RATE: u32 = 44_100;
/// A hearing that takes longer is given up (the answer then has no `heard`).
const HEAR_TIMEOUT: Duration = Duration::from_secs(60);

/// Answers of one data folder by `path:size:mtime`, oldest first (a file that could not be heard is
/// tried again).
type Kept = VecDeque<(String, Value)>;
static KEPT: Mutex<Option<(PathBuf, Kept)>> = Mutex::new(None);

/// Another kino may describe a sound in other words: its answers are left out.
const KEPT_BY: &str = env!("CARGO_PKG_VERSION");

fn kept_file(data_dir: &Path) -> PathBuf {
    data_dir.join("cache").join("sound-heard.json")
}

/// Uses the kept answers, read from disk the first time.
fn with_kept<T>(data_dir: &Path, work: impl FnOnce(&mut Kept) -> T) -> T {
    let mut slot = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(&*slot, Some((of, _)) if of == data_dir) {
        let read = || -> Option<Kept> {
            let bytes = std::fs::read(kept_file(data_dir)).ok()?;
            let (by, kept): (String, Kept) = serde_json::from_slice(&bytes).ok()?;
            (by == KEPT_BY).then_some(kept)
        };
        *slot = Some((data_dir.to_path_buf(), read().unwrap_or_default()));
    }
    work(&mut slot.as_mut().expect("just set").1)
}

/// The kept answer for a key.
fn kept(data_dir: &Path, key: &str) -> Option<Value> {
    with_kept(data_dir, |kept| {
        let found = kept.iter().find(|(k, _)| k == key);
        found.map(|(_, value)| value.clone())
    })
}

fn keep(data_dir: &Path, key: String, value: Value) {
    with_kept(data_dir, |kept| {
        while kept.len() >= SOUND_HEARD_LIMIT {
            kept.pop_front();
        }
        kept.push_back((key, value));
        let file = kept_file(data_dir);
        let temp = file.with_extension(format!("{}.tmp", std::process::id()));
        // A disk that takes no file only means the sound is heard again.
        let written = (serde_json::to_vec(&(KEPT_BY, &*kept)).map_err(std::io::Error::from))
            .and_then(|bytes| {
                std::fs::create_dir_all(data_dir.join("cache"))?;
                std::fs::write(&temp, bytes)?;
                std::fs::rename(&temp, &file)
            });
        if written.is_err() {
            let _ = std::fs::remove_file(&temp);
        }
    });
}

/// Words about a sound file that `work` finds, once per file and `what`. Blocking.
pub(crate) fn once(
    data_dir: &Path,
    file: &Path,
    what: &str,
    work: impl FnOnce() -> Option<String>,
) -> Option<String> {
    let key = format!("{what}:{}", key_of(file)?);
    if let Some(Value::String(found)) = kept(data_dir, &key) {
        return Some(found);
    }
    let found = work()?;
    keep(data_dir, key, Value::String(found.clone()));
    Some(found)
}
/// The loaded CLAP audio model, kept while kino runs (loading it takes seconds).
static CLAP: Mutex<Option<ClapEmbedder>> = Mutex::new(None);

/// SOUND_LABELS' CLAP vectors from the shipped table, or empty without it (or for another model).
fn label_vectors() -> &'static [(&'static str, Vec<f32>)] {
    static VECTORS: OnceLock<Vec<(&'static str, Vec<f32>)>> = OnceLock::new();
    VECTORS.get_or_init(|| {
        let Some(file) = kino_platform::discover_asset("sound-label-vectors.json", None) else {
            return Vec::new();
        };
        let Some(table) = std::fs::read(file)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        else {
            return Vec::new();
        };
        if table.get("model").and_then(Value::as_str) != Some(CLAP_MODEL) {
            return Vec::new();
        }
        SOUND_LABELS
            .iter()
            .filter_map(|(label, _)| {
                let text = table.get("labels")?.get(*label)?.as_str()?;
                Some((*label, decode_vector(text).ok()?))
            })
            .collect()
    })
}

/// The three labels nearest a sound's CLAP vector, `[label, score]` (`topLabels`).
fn top_labels(vector: &[f32]) -> Vec<(String, f64)> {
    let mut scored: Vec<(String, f64)> = label_vectors()
        .iter()
        .map(|(label, own)| {
            let score = (f64::from(dot(vector, own)) * 100.0 + 0.5).floor() / 100.0;
            (label.to_string(), score)
        })
        .collect();
    scored.sort_by(|a, b| b.1.partial_cmp(&a.1).unwrap_or(std::cmp::Ordering::Equal));
    scored.truncate(3);
    scored
}

/// A record from samples alone: measured facts, CLAP's labels (when `vector` is given) and the
/// family those make; its words are CLAP's best label (`measuredHeard`).
fn measured_heard(samples: &[f32], rate: u32, vector: Option<&[f32]>) -> Option<HeardRecord> {
    let features = sound_features(samples, f64::from(rate))?;
    let facts = facts_of(&features, classify_effect(&features));
    let clap = vector.map(top_labels).unwrap_or_default();
    let family = sound_family("", &clap, Some(&facts)).to_string();
    Some(HeardRecord {
        words: clap
            .first()
            .map(|(label, _)| label.clone())
            .unwrap_or_default(),
        r#use: None,
        family,
        clap,
        facts: Some(facts),
    })
}

/// The CLAP model's files when it is under `<data>/models` (`EAR` is fetched there).
fn clap_paths(data_dir: &Path) -> Option<ClapModelPaths> {
    let models = data_dir.join("models");
    [
        ClapModelPaths::from_dir(&models.join("hf/Xenova/clap-htsat-unfused")),
        ClapModelPaths::from_dir(&models),
    ]
    .into_iter()
    .find(|p| p.audio_model.is_file())
}

/// CLAP's audio half in its small form (34 MB): the ear model, which names what a sound is like.
pub(crate) const EAR: LocalModel = LocalModel {
    name: "the sound model",
    folder: "hf/Xenova/clap-htsat-unfused",
    setting: "KINO_MUSIC_DOWNLOAD",
    files: &[(
        "onnx",
        WhisperModelSpec {
            file: "audio_model_quantized.onnx",
            url: "https://huggingface.co/Xenova/clap-htsat-unfused/resolve/main/onnx/audio_model_quantized.onnx",
            bytes: 34_301_667,
            sha256: "3fcff2c8824e7bcb83a983f2a49edab3b60cbcf4872ac70efee517355173bd1f",
        },
    )],
};

/// The stretches of a sound the ear model hears, in seconds: all of a short one, else up to
/// `WINDOWS` of at most 10 s around the strongest starts (`sharp_starts`), then in the longest
/// stretches without one, in order.
fn windows(starts: &[(usize, f32)], seconds: f64) -> Vec<(f64, f64)> {
    if seconds <= HEARD_MAX_SECONDS {
        return vec![(0.0, seconds)];
    }
    let mut strongest = starts.to_vec();
    strongest.sort_by(|a, b| b.1.total_cmp(&a.1));
    let mut out: Vec<(f64, f64)> = Vec::new();
    for (tick, _) in strongest {
        let start = tick as f64 / 100.0;
        if out.iter().any(|(from, to)| (*from..*to).contains(&start)) {
            continue;
        }
        let mut from = (start - 0.5).min(seconds - 2.0).max(0.0);
        let mut to = (from + HEARD_MAX_SECONDS).min(seconds);
        for (a, b) in &out {
            if *b <= start {
                from = from.max(*b);
            } else {
                to = to.min(*a);
            }
        }
        out.push((from, to));
        if out.len() == WINDOWS {
            break;
        }
    }
    out.sort_by(|a, b| a.0.total_cmp(&b.0));
    // What is left goes to the longest stretches with no such start (wind, a drone).
    while out.len() < WINDOWS {
        let ends = std::iter::once(0.0).chain(out.iter().map(|w| w.1));
        let begins = (out.iter().map(|w| w.0)).chain(std::iter::once(seconds));
        let gaps = ends.zip(begins).enumerate();
        let Some((index, (from, to))) = gaps
            .filter(|(_, (from, to))| to - from >= 2.0)
            .max_by(|a, b| (a.1.1 - a.1.0).total_cmp(&(b.1.1 - b.1.0)))
        else {
            break;
        };
        out.insert(index, (from, to.min(from + HEARD_MAX_SECONDS)));
    }
    out
}

/// The labels nearest each heard stretch of a sound: `[[from, to, [[label, score], ...]], ...]`,
/// or None when the ear model did not answer.
fn nearest_now(data_dir: &Path, file: &Path) -> Option<Value> {
    let samples = crate::audio_measure::decode_mono_at(file, RATE).ok()?;
    let hz = f64::from(RATE);
    let seconds = samples.len() as f64 / hz;
    let starts = if seconds > HEARD_MAX_SECONDS {
        crate::sound_code::sharp_starts(&samples, RATE as usize)
    } else {
        Vec::new()
    };
    let heard: Vec<Value> = windows(&starts, seconds)
        .into_iter()
        .filter_map(|(from, to)| {
            let part = (from * hz) as usize..((to * hz) as usize).min(samples.len());
            let labels = top_labels(&clap_vector(data_dir, samples.get(part)?)?);
            (!labels.is_empty()).then(|| serde_json::json!([from, to, labels]))
        })
        .collect();
    (!heard.is_empty()).then_some(Value::Array(heard))
}

/// `nearest_now`, once per file.
pub(crate) async fn nearest_sounds(data_dir: &Path, file: &Path) -> Option<Value> {
    let key = format!("nearest:{}", key_of(file)?);
    kept_or(key, data_dir, file, nearest_now).await
}

/// Whether CLAP's text half (model and tokenizer) is installed, so words can be embedded.
pub(crate) fn clap_text_installed(data_dir: &Path) -> bool {
    clap_paths(data_dir).is_some_and(|p| p.text_model.is_file() && p.tokenizer.is_file())
}

/// Runs `work` with the loaded CLAP model when it is installed, else none. Blocking.
fn with_clap<T>(data_dir: &Path, work: impl FnOnce(&mut ClapEmbedder) -> Option<T>) -> Option<T> {
    let mut slot = CLAP.lock().ok()?;
    if slot.is_none() {
        let paths = clap_paths(data_dir)?;
        let onnx = OnnxRuntimeManager::new().with_search_root(data_dir.to_path_buf());
        *slot = Some(ClapEmbedder::new(onnx, paths));
    }
    work(slot.as_mut()?)
}

/// CLAP's vector for the samples when the model is installed under `<data>/models`, else none.
fn clap_vector(data_dir: &Path, samples: &[f32]) -> Option<Vec<f32>> {
    clap_audio(data_dir, samples, RATE)
}

/// CLAP's vector for mono samples at `rate` (a found sound effect's sounding stretch, as the
/// original's `embedSound`), when the model is installed. Blocking.
pub(crate) fn clap_audio(data_dir: &Path, samples: &[f32], rate: u32) -> Option<Vec<f32>> {
    if samples.is_empty() {
        return None;
    }
    with_clap(data_dir, |clap| clap.embed_audio(samples, rate).ok())
}

/// CLAP's text vector for a prompt, when the model's text half is installed. Blocking.
pub(crate) fn clap_text(data_dir: &Path, prompt: &str) -> Option<Vec<f32>> {
    if !clap_text_installed(data_dir) {
        return None;
    }
    with_clap(data_dir, |clap| {
        clap.embed_texts(&[prompt]).ok()?.into_iter().next()
    })
}

fn hear_now(data_dir: &Path, file: &Path) -> Option<Value> {
    let samples = crate::audio_measure::decode_mono_at(file, RATE).ok()?;
    let vector = clap_vector(data_dir, &samples);
    let record = measured_heard(&samples, RATE, vector.as_deref())?;
    serde_json::to_value(record).ok()
}

fn key_of(file: &Path) -> Option<String> {
    let meta = std::fs::metadata(file).ok()?;
    let modified = meta
        .modified()
        .ok()?
        .duration_since(UNIX_EPOCH)
        .ok()?
        .as_millis();
    Some(format!("{}:{}:{modified}", file.display(), meta.len()))
}

/// The heard record of a sound file on disk, measured once per size and modified time; `None`
/// when it cannot be decoded or measured in time.
pub(crate) async fn heard_file(data_dir: &Path, file: &Path) -> Option<Value> {
    // Its labels come once the model is here, so it is heard again then.
    let named = clap_paths(data_dir).is_some();
    let key = format!("heard {named}:{}", key_of(file)?);
    kept_or(key, data_dir, file, hear_now).await
}

/// The kept answer for `key`, else what `work` hears in the file now.
async fn kept_or(
    key: String,
    data_dir: &Path,
    file: &Path,
    work: fn(&Path, &Path) -> Option<Value>,
) -> Option<Value> {
    if let Some(found) = kept(data_dir, &key) {
        return Some(found);
    }
    let _one = crate::transcripts::HEARING.lock().await;
    // Another call may have heard it while this one waited.
    if let Some(found) = kept(data_dir, &key) {
        return Some(found);
    }
    let (folder, path): (PathBuf, PathBuf) = (data_dir.to_path_buf(), file.to_path_buf());
    let (tx, rx) = tokio::sync::oneshot::channel();
    let started = std::thread::Builder::new()
        .name("kino-sound-heard".into())
        .spawn(move || {
            #[cfg(target_os = "macos")]
            // SAFETY: changes the scheduling class of this new thread only.
            unsafe {
                libc::pthread_set_qos_class_self_np(libc::qos_class_t::QOS_CLASS_UTILITY, 0);
            }
            let _ = tx.send(work(&folder, &path));
        });
    if started.is_err() {
        return None;
    }
    // Timed out or failed: not kept, so a later call tries again.
    let heard = tokio::time::timeout(HEAR_TIMEOUT, rx).await.ok()?.ok()??;
    keep(data_dir, key, heard.clone());
    Some(heard)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_sound_is_heard_around_its_strongest_starts() {
        assert_eq!(windows(&[(20, 1.0)], 4.0), [(0.0, 4.0)]);
        // Three stretches of at most 10 s that never overlap, in order; the weakest start is left out.
        let starts = [
            (100, 0.4),
            (1_250, 0.9),
            (1_300, 0.8),
            (2_990, 0.7),
            (4_000, 0.3),
        ];
        assert_eq!(
            windows(&starts, 41.0),
            [(0.5, 10.5), (12.0, 22.0), (29.4, 39.4)]
        );
        // One right before another is cut short where the other begins.
        assert_eq!(
            windows(&[(700, 0.5), (1_250, 0.9)], 30.0),
            [(6.5, 12.0), (12.0, 22.0), (22.0, 30.0)]
        );
        assert_eq!(
            windows(&[], 25.0),
            [(0.0, 10.0), (10.0, 20.0), (20.0, 25.0)]
        );
    }

    #[tokio::test]
    async fn a_short_file_is_heard_once_with_its_facts() {
        let dir = std::env::temp_dir().join(format!("kino-heard-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        // A 0.4 s click: a sharp attack that falls away.
        let rate = 44_100u32;
        let samples: Vec<i16> = (0..(rate as usize * 2 / 5))
            .map(|i| {
                let t = i as f64 / f64::from(rate);
                let fall = (-t * 30.0).exp();
                (fall * (t * 2_000.0 * std::f64::consts::TAU).sin() * 20_000.0) as i16
            })
            .collect();
        let mut wav = Vec::new();
        let body = samples.len() * 2;
        wav.extend_from_slice(b"RIFF");
        wav.extend_from_slice(&(36 + body as u32).to_le_bytes());
        wav.extend_from_slice(b"WAVEfmt ");
        wav.extend_from_slice(&16u32.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&1u16.to_le_bytes());
        wav.extend_from_slice(&rate.to_le_bytes());
        wav.extend_from_slice(&(rate * 2).to_le_bytes());
        wav.extend_from_slice(&2u16.to_le_bytes());
        wav.extend_from_slice(&16u16.to_le_bytes());
        wav.extend_from_slice(b"data");
        wav.extend_from_slice(&(body as u32).to_le_bytes());
        for s in &samples {
            wav.extend_from_slice(&s.to_le_bytes());
        }
        let file = dir.join("click.wav");
        std::fs::write(&file, &wav).expect("write wav");
        // No CLAP model in this data folder: facts and a family, no labels.
        let heard = heard_file(&dir, &file).await.expect("heard");
        // The heard length is where the click falls quiet, inside the 0.4 s file.
        let seconds = heard["facts"]["seconds"].as_f64().unwrap_or_default();
        assert!(seconds > 0.05 && seconds < 0.4, "{heard}");
        assert!(
            heard["family"].as_str().is_some_and(|f| !f.is_empty()),
            "{heard}"
        );
        assert_eq!(heard["words"], "");
        // Kept by size and modified time: the same answer without decoding again.
        assert_eq!(heard_file(&dir, &file).await, Some(heard.clone()));
        // And on disk, for a kino started later: here the memory holds another folder's answers.
        assert_eq!(kept(&dir.join("other"), "any"), None);
        let key = format!("heard false:{}", key_of(&file).expect("a key"));
        assert_eq!(kept(&dir, &key), Some(heard));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
