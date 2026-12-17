//! A voice's word transcript, made on this computer with whisper.cpp the first time an op needs it
//! and kept beside the media file as the original keeps it (`backend/speech/transcribe.mjs`
//! createTranscriptCache, `name-hint.mjs`, the service's transcripts): `<file>.words-<model>`, or
//! `<file>.words-<model>-<8 hex>` when whisper was told the project's names (the hex is the start of
//! the SHA-256 of the names joined by new lines). The same JSON: `{version, model, duration, words:
//! [{text, start, end, p, cut?, unclear?}], tail, names?}`. A kept file counts while it is at least
//! as new as the media file and of version 1 or 2, so each file is heard once. A credited sound
//! effect has no words and is never heard. Without whisper-cli or a model the answer is the
//! original's error with its install step; no words are ever made up.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use kino_audio_plan::speech::Transcript;
use kino_ml::transcribe::{TRANSCRIPT_VERSION, model_name_from_path};
use kino_ml::{MlError, TranscribeRequest, Transcriber, WhisperCliConfig, WhisperCliTranscriber};
use kino_schema::Document;
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::audio_measure::{keep, sidecar};

/// The original's install step (`transcribe.mjs` INSTALL_HELP).
pub(crate) const INSTALL_HELP: &str = "Install whisper.cpp (macOS: brew install whisper-cpp) and put a model file such as ggml-small.en.bin (from huggingface.co/ggerganov/whisper.cpp) in ~/.kino/models/, or set KINO_WHISPER_MODEL to its path. For other languages, also put ggml-small.bin in ~/.kino/models/ (kino fetches it once when a clip needs it). kino transcribes on this computer.";
/// The model a kept transcript is looked up by when no model is set up here (the default one).
const DEFAULT_MODEL: &str = "small.en";
/// A file whisper failed on waits this long before another try (a missing tool is not kept).
const FAILED_RETRY: Duration = Duration::from_secs(600);
const FAILED_LIMIT: usize = 512;

/// The sidecar suffix for a model and names: `.words-<model>[-<8 hex>]` (`sidecarPath`).
pub(crate) fn words_suffix(model: &str, names: &[String]) -> String {
    let model: String = model
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '.' || c == '-' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if names.is_empty() {
        return format!(".words-{model}");
    }
    let hash = Sha256::digest(names.join("\n").as_bytes());
    let hex: String = hash.iter().take(4).map(|b| format!("{b:02x}")).collect();
    format!(".words-{model}-{hex}")
}

/// The name-like words of the brief, which whisper is told (`projectNames`): from its fields' text
/// and quotes, its log's questions and answers and every text in its style, sorted.
pub(crate) fn project_names(brief: Option<&Value>) -> Vec<String> {
    let Some(brief) = brief else {
        return Vec::new();
    };
    let mut told: Vec<&str> = Vec::new();
    if let Some(fields) = brief.get("fields").and_then(Value::as_object) {
        for field in fields.values() {
            told.extend(
                ["text", "quote"]
                    .iter()
                    .filter_map(|k| field.get(*k)?.as_str()),
            );
        }
    }
    for entry in brief
        .get("log")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        told.extend(["q", "a"].iter().filter_map(|k| entry.get(*k)?.as_str()));
    }
    fn strings<'a>(value: &'a Value, out: &mut Vec<&'a str>) {
        match value {
            Value::String(text) => out.push(text),
            Value::Array(list) => list.iter().for_each(|v| strings(v, out)),
            Value::Object(map) => map.values().for_each(|v| strings(v, out)),
            _ => {}
        }
    }
    if let Some(style) = brief.get("style") {
        strings(style, &mut told);
    }
    let mut names = kino_ml::names_in(&told);
    names.sort_by(|a, b| {
        a.to_lowercase()
            .cmp(&b.to_lowercase())
            .then_with(|| a.cmp(b))
    });
    names
}

/// The names the voice playing `src` is heard with, and whether they are pinned
/// (`speechNamesFor`): a voice cut_speech cut keeps the names its transcript was heard with (its
/// cut words are positions in that transcript); any other voice the project's names.
pub(crate) fn speech_names_for(
    doc: &Document,
    brief: Option<&Value>,
    src: &str,
) -> (Vec<String>, bool) {
    let cut = doc.scenes.iter().flat_map(|s| &s.layers).find(|l| {
        l.src == src
            && l.extra
                .get("cutWords")
                .and_then(Value::as_array)
                .is_some_and(|w| !w.is_empty())
    });
    match cut {
        Some(layer) => {
            let names = layer
                .extra
                .get("heardWith")
                .and_then(Value::as_array)
                .map(|list| {
                    list.iter()
                        .filter_map(|n| n.as_str().map(str::to_string))
                        .collect()
                })
                .unwrap_or_default();
            (names, true)
        }
        None => (project_names(brief), false),
    }
}

/// A sound from the sound library (credit id `sfx:...` in its media record): no words to hear.
pub(crate) fn is_sound_effect(file: &Path) -> bool {
    std::fs::read(sidecar(file, ".json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|record| {
            record["credit"]["id"]
                .as_str()
                .map(|id| id.starts_with("sfx:"))
        })
        .unwrap_or(false)
}

fn effect_transcript() -> Transcript {
    Transcript::default()
}

/// The model set up here (`whisperSetup`): its path and name, or the original's error with the
/// install step.
pub(crate) fn setup(config: &WhisperCliConfig) -> Result<(PathBuf, String), String> {
    let model = config
        .default_model_path
        .clone()
        .filter(|p| p.is_file())
        .ok_or_else(|| {
            let at = std::env::var("KINO_WHISPER_MODEL")
                .ok()
                .filter(|v| !v.trim().is_empty())
                .map(|v| format!(" at {v}"))
                .unwrap_or_default();
            format!("No whisper model file{at}. {INSTALL_HELP}")
        })?;
    let name = model_name_from_path(&model);
    Ok((model, name))
}

/// The model name kept transcripts are looked up by: the one set up here, else the default.
fn model_name(config: &WhisperCliConfig) -> String {
    setup(config)
        .map(|(_, name)| name)
        .unwrap_or_else(|_| DEFAULT_MODEL.to_string())
}

/// A kept transcript file, when it is at least as new as the media file and of version 1 or 2
/// with a list of words.
fn read_kept(file: &Path, path: &Path) -> Option<Transcript> {
    let modified = |path: &Path| std::fs::metadata(path).and_then(|m| m.modified()).ok();
    if modified(path)? < modified(file)? {
        return None;
    }
    let value: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    let version = value["version"].as_u64()?;
    if !(1..=u64::from(TRANSCRIPT_VERSION)).contains(&version) || !value["words"].is_array() {
        return None;
    }
    serde_json::from_value(value).ok()
}

/// The kept transcript of `file` (`readFirstSaved`): the one heard with these names, else (unless
/// `exact`) the one heard without names, else (with `any`) one heard with other names. Never
/// transcribes.
pub(crate) fn saved_in(
    file: &Path,
    model: &str,
    names: &[String],
    exact: bool,
    any: bool,
) -> Option<Transcript> {
    let base = sidecar(file, &words_suffix(model, &[]));
    let mut files = vec![sidecar(file, &words_suffix(model, names))];
    if !exact {
        files.push(base.clone());
    }
    if any
        && !exact
        && let (Some(dir), Some(prefix)) = (
            file.parent(),
            base.file_name()
                .and_then(|n| n.to_str())
                .map(|n| format!("{n}-")),
        )
    {
        let mut others: Vec<String> = std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok())
            .filter(|n| n.starts_with(&prefix) && !n.ends_with(".tmp"))
            .collect();
        others.sort();
        files.extend(others.into_iter().map(|n| dir.join(n)));
    }
    let mut seen = std::collections::HashSet::new();
    files
        .into_iter()
        .filter(|path| seen.insert(path.clone()))
        .find_map(|path| read_kept(file, &path))
}

/// The kept transcript of the voice `src` plays from `file`, or `None` (`transcripts.saved`).
/// `any`: one heard with older names counts too.
pub(crate) fn saved(
    file: &Path,
    doc: &Document,
    brief: Option<&Value>,
    src: &str,
    any: bool,
) -> Option<Transcript> {
    if is_sound_effect(file) {
        return Some(effect_transcript());
    }
    let (names, pinned) = speech_names_for(doc, brief, src);
    saved_in(
        file,
        &model_name(&WhisperCliConfig::discover()),
        &names,
        pinned,
        any,
    )
}

/// Files whisper failed on lately, by transcript path (never more than FAILED_LIMIT).
static FAILED: Mutex<Vec<(PathBuf, Instant, String)>> = Mutex::new(Vec::new());
/// One whisper run at a time in this process.
pub(crate) static HEARING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

fn failed_lately(path: &Path) -> Option<String> {
    let failed = FAILED.lock().ok()?;
    failed
        .iter()
        .find(|(p, at, _)| p == path && at.elapsed() < FAILED_RETRY)
        .map(|(_, _, error)| error.clone())
}

fn remember_failure(path: &Path, error: &str) {
    if let Ok(mut failed) = FAILED.lock() {
        failed.retain(|(p, at, _)| p != path && at.elapsed() < FAILED_RETRY);
        failed.push((path.to_path_buf(), Instant::now(), error.to_string()));
        if failed.len() > FAILED_LIMIT {
            failed.remove(0);
        }
    }
}

/// The transcript of the voice `src` plays from `file`, made with whisper when none is kept
/// (`transcripts.get`).
pub(crate) async fn get(
    file: &Path,
    doc: &Document,
    brief: Option<&Value>,
    src: &str,
) -> Result<Transcript, String> {
    if is_sound_effect(file) {
        return Ok(effect_transcript());
    }
    let (names, _) = speech_names_for(doc, brief, src);
    let config = WhisperCliConfig::discover();
    // A transcript kept earlier is real words: it counts without whisper set up here.
    let kept_path = sidecar(file, &words_suffix(&model_name(&config), &names));
    if let Some(kept) = read_kept(file, &kept_path) {
        return Ok(kept);
    }
    let (model, model_name) = setup(&config)?;
    hear(file, &names, config, model, &model_name).await
}

/// The model name kept transcripts are named by on this computer.
#[cfg(test)]
pub(crate) fn current_model_name() -> String {
    model_name(&WhisperCliConfig::discover())
}

/// The kept transcript for these names, else one whisper run, kept beside the file.
async fn hear(
    file: &Path,
    names: &[String],
    config: WhisperCliConfig,
    model: PathBuf,
    model_name: &str,
) -> Result<Transcript, String> {
    let suffix = words_suffix(model_name, names);
    let path = sidecar(file, &suffix);
    if let Some(kept) = read_kept(file, &path) {
        return Ok(kept);
    }
    if let Some(error) = failed_lately(&path) {
        return Err(error);
    }
    if !config.binary_exists() {
        return Err(format!(
            "whisper-cli was not found ({}). {INSTALL_HELP}",
            config.binary_path.display()
        ));
    }
    let _one = HEARING.lock().await;
    // Another call may have heard it while this one waited.
    if let Some(kept) = read_kept(file, &path) {
        return Ok(kept);
    }
    let binary = config.binary_path.clone();
    let transcriber = WhisperCliTranscriber::new(config);
    let mut request = TranscribeRequest::new(file);
    request.names = names.to_vec();
    request.model_path = Some(model);
    match transcriber.transcribe(&request).await {
        Ok(result) => {
            let mut transcript = result.to_audio_plan_transcript();
            transcript
                .model
                .get_or_insert_with(|| model_name.to_string());
            if let Ok(mut value) = serde_json::to_value(&transcript) {
                value["version"] = result.version.max(1).into();
                keep(file, &suffix, &value);
            }
            Ok(transcript)
        }
        Err(MlError::ToolUnavailable(_)) => Err(format!(
            "whisper-cli was not found ({}). {INSTALL_HELP}",
            binary.display()
        )),
        Err(MlError::ModelUnavailable(_)) => Err(format!("No whisper model file. {INSTALL_HELP}")),
        Err(error) => {
            let message = format!("whisper could not transcribe the file: {error}");
            remember_failure(&path, &message);
            Err(message)
        }
    }
}

/// Per-voice words of a scene for heard.txt, one entry per voice: its name and either its words
/// on the scene's clock (unclear words left out) or why it has no transcript.
pub(crate) type VoiceWords = (String, Result<Vec<(f64, f64, String)>, String>);

/// Each voice the scene plays (not muted, not a song): its words from its transcript, made when
/// missing (`viewerHeard`). Songs (`isMusicFile`) and files outside the library are left out.
pub(crate) async fn scene_voices(
    svc: &crate::AgentService,
    doc: &Document,
    brief: Option<&Value>,
    scene: &kino_schema::Scene,
) -> Vec<VoiceWords> {
    use kino_schema::LayerType;
    let mut done: std::collections::HashSet<&str> = std::collections::HashSet::new();
    let mut out = Vec::new();
    for layer in &scene.layers {
        let audible = layer.volume > 0.0
            || layer
                .animations
                .iter()
                .any(|a| kino_audio_plan::common::anim_to_volume(a).is_some());
        if !matches!(layer.layer_type, LayerType::Audio | LayerType::Video)
            || layer.src.is_empty()
            || !layer.visible
            || done.contains(layer.id.as_str())
            || !audible
        {
            continue;
        }
        let pieces = kino_audio_plan::speech::speech_pieces(scene, layer);
        let pieces = if pieces.is_empty() {
            vec![layer]
        } else {
            pieces
        };
        done.extend(pieces.iter().map(|p| p.id.as_str()));
        let Some(file) = crate::audio_measure::library_file(svc, pieces[0]) else {
            continue;
        };
        if crate::timeline_ops::music_beats(&file).is_some() {
            continue;
        }
        let words = match get(&file, doc, brief, &pieces[0].src).await {
            Ok(transcript) => {
                Ok(
                    kino_audio_plan::speech::speech_words(scene, &pieces, &transcript)
                        .into_iter()
                        .filter(|w| !w.unclear)
                        .map(|w| (w.start, w.end, w.text))
                        .collect(),
                )
            }
            Err(error) => Err(error
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(120)
                .collect()),
        };
        out.push((pieces[0].name.clone(), words));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn words_file_names_match_the_original() {
        assert_eq!(words_suffix("small.en", &[]), ".words-small.en");
        // sha256("Zuri") starts with these 4 bytes.
        let hash = Sha256::digest(b"Zuri\nKino");
        let hex: String = hash.iter().take(4).map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            words_suffix("small en", &["Zuri".into(), "Kino".into()]),
            format!(".words-small_en-{hex}")
        );
    }

    #[test]
    fn project_names_come_from_the_brief_sorted() {
        let brief = json!({
            "fields": {"goal": {"text": "A promo for Zuri and her shop Bloom"}},
            "log": [{"q": "Who speaks?", "a": "Zuri speaks, then Marcus"}],
            "style": {"spine": [{"intent": "Bloom opens"}]}
        });
        let names = project_names(Some(&brief));
        assert!(names.contains(&"Zuri".to_string()), "{names:?}");
        let mut sorted = names.clone();
        sorted.sort_by_key(|n| n.to_lowercase());
        assert_eq!(names, sorted);
        assert!(project_names(None).is_empty());
    }

    #[test]
    fn kept_transcripts_count_while_newer_and_of_a_known_version() {
        let dir = std::env::temp_dir().join(format!("kino-words-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("0123abcd-0000-4000-8000-0000000000aa.wav");
        std::fs::write(&file, b"media").unwrap();
        let words = json!({"version": 2, "model": "small.en", "duration": 2.0, "tail": 2.0,
            "words": [{"text": "Hello", "start": 0.1, "end": 0.5, "p": 0.9}]});
        keep(&file, &words_suffix("small.en", &[]), &words);
        let names = vec!["Zuri".to_string()];
        // Heard without names: counts for names unless exact.
        assert_eq!(
            saved_in(&file, "small.en", &names, false, false)
                .unwrap()
                .words
                .len(),
            1
        );
        assert!(saved_in(&file, "small.en", &names, true, false).is_none());
        // Another version does not count.
        keep(
            &file,
            &words_suffix("small.en", &[]),
            &json!({"version": 3, "words": []}),
        );
        assert!(saved_in(&file, "small.en", &[], false, false).is_none());
        // Heard with other names counts only with any.
        keep(&file, &words_suffix("small.en", &["Other".into()]), &words);
        assert!(saved_in(&file, "small.en", &names, false, false).is_none());
        assert!(saved_in(&file, "small.en", &names, false, true).is_some());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn missing_whisper_says_how_to_install_and_a_real_run_is_kept() {
        let mut config = WhisperCliConfig::discover();
        let real = config.clone();
        config.default_model_path = None;
        let error = setup(&config).unwrap_err();
        assert!(
            error.starts_with("No whisper model file") && error.ends_with(INSTALL_HELP),
            "{error}"
        );
        let dir = std::env::temp_dir().join(format!("kino-hear-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("0123abcd-0000-4000-8000-0000000000ab.wav");
        // Two seconds of a quiet tone: whisper runs on it, and what it hears is kept.
        let rate = 16_000u32;
        let tone: Vec<f32> = (0..rate * 2)
            .map(|i| 0.05 * (i as f32 * 440.0 * std::f32::consts::TAU / rate as f32).sin())
            .collect();
        let audio = kino_audio::StereoAudio::new(tone.clone(), tone, rate, rate, 1);
        kino_audio::write_wav_file(&file, &audio, kino_audio::WavSampleFormat::Pcm16).unwrap();
        config.binary_path = PathBuf::from("/nonexistent/whisper-cli");
        config.default_model_path = Some(file.clone());
        let missing = hear(&file, &[], config, file.clone(), "test")
            .await
            .unwrap_err();
        assert!(
            missing.starts_with("whisper-cli was not found") && missing.ends_with(INSTALL_HELP),
            "{missing}"
        );
        // A real voice (macOS `say` writes it to a file, nothing plays) heard by the real whisper.
        let spoken = dir.join("0123abcd-0000-4000-8000-0000000000ac.wav");
        let said = std::process::Command::new("/usr/bin/say")
            .args([
                "-o",
                &spoken.to_string_lossy(),
                "--data-format=LEI16@16000",
                "hello world",
            ])
            .status()
            .is_ok_and(|s| s.success());
        match setup(&real) {
            Ok((model, name)) if real.binary_exists() && said => {
                let heard = hear(&spoken, &[], real, model, &name)
                    .await
                    .expect("whisper ran");
                let text: String = heard.words.iter().map(|w| w.text.to_lowercase()).collect();
                assert!(text.contains("hello"), "{text}");
                let kept = read_kept(&spoken, &sidecar(&spoken, &words_suffix(&name, &[])));
                assert_eq!(kept.expect("kept").words.len(), heard.words.len());
            }
            _ => {
                println!("skipped the real whisper run: whisper-cli, its model or `say` is missing")
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
