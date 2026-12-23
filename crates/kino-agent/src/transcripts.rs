//! Local word-timed voice transcription via whisper.cpp, cached beside the media file as
//! `<file>.words-<model>`, or
//! `<file>.words-<model>-<8 hex>` when whisper was told the project's names (the hex is the start of
//! the SHA-256 of the names joined by new lines). The same JSON: `{version, model, duration, words:
//! [{text, start, end, p, cut?, unclear?}], tail, names?}`. A kept file counts while it is at least
//! as new as the media file and of version 1 or 2, so each file is heard once. A credited sound
//! effect has no words and is never heard. Without whisper-cli or a model an actionable
//! install error is returned; no words are ever invented.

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

/// Actionable install guidance when whisper-cli or a model is missing.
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

/// A sound from the sound library or written by make_sound (credit id `sfx:...` or `made:...` in
/// its media record): no words to hear.
pub(crate) fn is_sound_effect(file: &Path) -> bool {
    std::fs::read(sidecar(file, ".json"))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
        .and_then(|record| {
            record["credit"]["id"]
                .as_str()
                .map(|id| id.starts_with("sfx:") || id.starts_with("made:"))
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
    let mut kept: Transcript = serde_json::from_value(value).ok()?;
    kept.doubt_noise();
    Some(kept)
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
    let config = WhisperCliConfig::discover();
    // A clip heard in its own language (`heard`) reads that way first.
    if any
        && !pinned
        && let Some((_, language_model)) = language_setup(&config)
        && let Some(guess) = guess_of(file, &language_model)
        && guess.other_language()
        && let Some(kept) = saved_in(file, &language_model, &names, false, true)
    {
        return Some(guess.on(kept));
    }
    saved_in(file, &model_name(&config), &names, pinned, any)
}

// ---- other languages --------------------------------------------------

/// Whisper decides the language from its first 30 s window (`DETECT_MOST`).
const DETECT_MOST: f64 = 30.0;

/// The language whisper heard in a file, kept in `<file>.lang-<model>`: `{language, p}`.
pub(crate) struct LanguageGuess {
    pub(crate) language: String,
    pub(crate) p: Option<f64>,
}

impl LanguageGuess {
    /// Whisper is sure enough of a language that is not English to hear the clip in it
    /// (`heardOtherLanguage`: a guess with no p counts as sure).
    fn other_language(&self) -> bool {
        !self.language.is_empty()
            && self.language != "en"
            && !self.p.is_some_and(|p| p < kino_ml::transcribe::LANG_SURE)
    }

    /// The transcript with this language and its p, as `heard` answers it.
    fn on(&self, mut transcript: Transcript) -> Transcript {
        transcript.language = Some(self.language.clone());
        transcript.language_p = self.p;
        transcript
    }
}

/// The multilingual model on this computer and its name (`languageSetup`), or None. Never
/// fetches it.
fn language_setup(config: &WhisperCliConfig) -> Option<(PathBuf, String)> {
    let model = config
        .multilingual_model_path
        .clone()
        .filter(|p| p.is_file())?;
    let name = model_name_from_path(&model);
    Some((model, name))
}

/// The kept language guess of `file` for `model` (`guessOf`), or None when not checked yet.
fn guess_of(file: &Path, model: &str) -> Option<LanguageGuess> {
    let value: Value =
        serde_json::from_slice(&std::fs::read(sidecar(file, &format!(".lang-{model}"))).ok()?)
            .ok()?;
    Some(LanguageGuess {
        language: value["language"].as_str()?.to_string(),
        p: value["p"].as_f64(),
    })
}

/// The English model wrote some word on this transcript (sure or not), so there may be a voice in
/// it (`wroteWords`): on a Spanish line it writes only unsure sound-alike words.
fn wrote_words(english: &Transcript) -> bool {
    english
        .words
        .iter()
        .any(|w| w.text != "(unclear)" && w.text.chars().any(char::is_alphanumeric))
}

/// The language whisper hears in the first 30 s of `file` (`detectLanguage` with no spans): one
/// run of `whisper-cli -l auto -dl`, the language's p read from its log line. None when the file
/// has no sound or whisper names no language.
async fn detect_language(
    file: &Path,
    config: &WhisperCliConfig,
    model: &Path,
) -> Result<Option<LanguageGuess>, String> {
    let rate = kino_ml::transcribe::SPEECH_SAMPLE_RATE;
    let source = file.to_path_buf();
    let samples =
        tokio::task::spawn_blocking(move || crate::audio_measure::decode_mono_at(&source, rate))
            .await
            .map_err(|e| e.to_string())??;
    if samples.is_empty() {
        return Ok(None);
    }
    let most = (DETECT_MOST * f64::from(rate)) as usize;
    let folder = std::env::temp_dir().join(format!(
        "kino-detect-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    let wav = folder.join("detect.wav");
    let result = async {
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let bytes = kino_ml::pcm16_wav_bytes(&samples[..samples.len().min(most)], rate);
        std::fs::write(&wav, bytes).map_err(|e| e.to_string())?;
        let args = [
            "-m".to_string(),
            model.to_string_lossy().into_owned(),
            "-l".to_string(),
            "auto".to_string(),
            "-dl".to_string(),
            "-oj".to_string(),
            "-t".to_string(),
            "4".to_string(),
            wav.to_string_lossy().into_owned(),
        ];
        let output = {
            let _one = HEARING.lock().await;
            let run = tokio::process::Command::new(&config.binary_path)
                .args(&args)
                .kill_on_drop(true)
                .output();
            tokio::time::timeout(Duration::from_secs(120), run)
                .await
                .map_err(|_| "whisper-cli timed out after 120 seconds.".to_string())?
                .map_err(|e| e.to_string())?
        };
        let stderr = String::from_utf8_lossy(&output.stderr);
        let logged = regex_lite::Regex::new(r"auto-detected language: (\w+) \(p = ([\d.]+)\)")
            .expect("language pattern")
            .captures(&stderr)
            .map(|c| (c[1].to_string(), c[2].parse::<f64>().ok()));
        let written = std::fs::read(format!("{}.json", wav.display()))
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|json| json["result"]["language"].as_str().map(str::to_string));
        let language = written.or_else(|| logged.as_ref().map(|(l, _)| l.clone()));
        Ok(language.map(|language| LanguageGuess {
            language,
            p: logged
                .and_then(|(_, p)| p)
                .map(|p| (p * 100.0).round() / 100.0),
        }))
    }
    .await;
    let _ = std::fs::remove_dir_all(&folder);
    result
}

/// The transcript of a clip as said (`transcripts.heard`): `english` (the English model's
/// transcript) when it holds no voice, the multilingual model is not on this computer, or whisper
/// hears English (or is unsure, LANG_SURE); else the clip heard in its own language once, kept as
/// `<file>.words-<multilingual model>[-<8 hex>]` with whisper's English segments, answered with
/// its language and languageP. The language check is kept in `<file>.lang-<model>` and made once.
/// A clip the English model reads as another language while the multilingual model is not here
/// starts its one fetch (`fetch_language_model`, in the background; `language_model_fetching`
/// says it runs); a failed check or hearing answers `english`.
pub(crate) async fn heard(
    file: &Path,
    doc: &Document,
    brief: Option<&Value>,
    src: &str,
    english: Transcript,
) -> Transcript {
    let (names, _) = speech_names_for(doc, brief, src);
    heard_with(file, &names, english, true).await
}

/// `hearInOwnLanguage`: as `heard`, for a file outside a project (a found video's stretch), and
/// never fetches the model.
pub(crate) async fn hear_in_own_language(
    file: &Path,
    names: &[String],
    english: Transcript,
) -> Transcript {
    heard_with(file, names, english, false).await
}

/// `transcribeFile`: a file outside a project heard by the English model, kept beside it.
pub(crate) async fn hear_file(file: &Path) -> Result<Transcript, String> {
    let config = WhisperCliConfig::discover();
    let (model, model_name) = setup(&config)?;
    hear(file, &[], config, model, &model_name, None).await
}

async fn heard_with(file: &Path, names: &[String], english: Transcript, fetch: bool) -> Transcript {
    let read = kino_audio_plan::speech::read_clip_sound(&english);
    if read.lines.is_empty() && read.voice.is_empty() && !wrote_words(&english) {
        return english;
    }
    let config = WhisperCliConfig::discover();
    let Some((model, model_name)) = language_setup(&config) else {
        if fetch && read.other_language {
            start_language_fetch();
        }
        return english;
    };
    let guess = match guess_of(file, &model_name) {
        Some(guess) => guess,
        None => {
            if !config.binary_exists() {
                return english;
            }
            let Ok(Some(guess)) = detect_language(file, &config, &model).await else {
                return english;
            };
            keep(
                file,
                &format!(".lang-{model_name}"),
                &serde_json::json!({ "language": guess.language, "p": guess.p }),
            );
            guess
        }
    };
    if !guess.other_language() {
        return english;
    }
    match hear(
        file,
        names,
        config,
        model,
        &model_name,
        Some(&guess.language),
    )
    .await
    {
        Ok(transcript) => guess.on(transcript),
        Err(_) => english,
    }
}

// ---- the multilingual model, fetched once (`fetchLanguageModel`) -------------------------------

/// Where the fetch stands in this process: running, or failed (never tried again this run).
#[derive(Debug, Clone, Copy, PartialEq)]
enum Fetch {
    Running,
    Failed,
}
static LANGUAGE_FETCH: Mutex<Option<Fetch>> = Mutex::new(None);

/// The multilingual model is being fetched now (the answer's `languageModel: "fetching"`).
pub(crate) fn language_model_fetching() -> bool {
    LANGUAGE_FETCH
        .lock()
        .map(|f| *f == Some(Fetch::Running))
        .unwrap_or(false)
}

/// No web request from a test, offline (KINO_NO_OUTSIDE) or with KINO_LANG_DOWNLOAD=0.
pub(crate) fn fetch_refused() -> Option<&'static str> {
    let off = |name: &str| std::env::var(name).ok();
    (cfg!(test)
        || off("KINO_LANG_DOWNLOAD").as_deref() == Some("0")
        || off("KINO_NO_OUTSIDE").as_deref() == Some("1"))
    .then_some("no downloads here")
}

/// Starts the one fetch of this run when none ran yet (`fetchState === null`).
fn start_language_fetch() {
    {
        let Ok(mut state) = LANGUAGE_FETCH.lock() else {
            return;
        };
        if state.is_some() {
            return;
        }
        *state = Some(Fetch::Running);
    }
    let home = std::env::var_os("HOME").map(PathBuf::from);
    let done = |ok: bool| {
        if let Ok(mut state) = LANGUAGE_FETCH.lock() {
            *state = if ok { None } else { Some(Fetch::Failed) };
        }
    };
    let (Some(home), None, Ok(runtime)) =
        (home, fetch_refused(), tokio::runtime::Handle::try_current())
    else {
        done(false);
        return;
    };
    runtime.spawn(async move {
        let fetched =
            fetch_language_model(&home, kino_ml::transcribe::MULTILINGUAL_MODEL.url).await;
        done(fetched.is_ok());
    });
}

/// The hosts a fetch may end on (`MODEL_HOSTS`); a release file of GitHub's ends on its file host.
fn model_host(host: &str) -> bool {
    ["huggingface.co", "hf.co", "githubusercontent.com"]
        .iter()
        .any(|h| host == *h || host.ends_with(&format!(".{h}")))
}

/// Fetches the multilingual model into `<home>/.kino/models` once (488 MB): written to a .part file
/// beside it and renamed into place only when its size and SHA-256 match. Answers its path.
pub(crate) async fn fetch_language_model(home: &Path, url: &str) -> Result<PathBuf, String> {
    let spec = kino_ml::transcribe::WhisperModelSpec {
        url,
        ..kino_ml::transcribe::MULTILINGUAL_MODEL
    };
    let folder = home.join(".kino").join("models");
    let target = folder.join(spec.file);
    if target.exists() {
        return Ok(target);
    }
    if let Some(why) = fetch_refused() {
        return Err(why.to_string());
    }
    fetch_model(&folder, spec).await
}

/// Fetches one pinned model file into `folder`: written to a .part file beside it and renamed into
/// place only when its size and SHA-256 match. Answers its path.
pub(crate) async fn fetch_model(
    folder: &Path,
    spec: kino_ml::transcribe::WhisperModelSpec<'_>,
) -> Result<PathBuf, String> {
    let target = folder.join(spec.file);
    std::fs::create_dir_all(folder).map_err(|e| e.to_string())?;
    let uuid = uuid::Uuid::new_v4().simple().to_string();
    let partial = folder.join(format!(
        "{}.{}.{}.part",
        spec.file,
        std::process::id(),
        &uuid[..8]
    ));
    let result = async {
        // A connection that says nothing for a minute has failed; a slow one goes on.
        let mut response = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .read_timeout(Duration::from_secs(60))
            .build()
            .map_err(|e| e.to_string())?
            .get(spec.url)
            .send()
            .await
            .map_err(|e| e.to_string())?;
        let host = response
            .url()
            .host_str()
            .unwrap_or("huggingface.co")
            .to_string();
        if !response.status().is_success() || !model_host(&host) {
            return Err(format!(
                "the download failed (HTTP {}, {host})",
                response.status().as_u16()
            ));
        }
        let mut out = tokio::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&partial)
            .await
            .map_err(|e| e.to_string())?;
        let mut hash = Sha256::new();
        let mut received: u64 = 0;
        while let Some(chunk) = response.chunk().await.map_err(|e| e.to_string())? {
            received += chunk.len() as u64;
            hash.update(&chunk);
            tokio::io::AsyncWriteExt::write_all(&mut out, &chunk)
                .await
                .map_err(|e| e.to_string())?;
        }
        tokio::io::AsyncWriteExt::flush(&mut out)
            .await
            .map_err(|e| e.to_string())?;
        let hex: String = hash.finalize().iter().map(|b| format!("{b:02x}")).collect();
        if received != spec.bytes || hex != spec.sha256 {
            return Err(format!("the download did not match ({received} bytes)"));
        }
        kino_store::atomic::move_into_place(&partial, &target).map_err(|e| e.to_string())?;
        Ok(target.clone())
    }
    .await;
    let _ = std::fs::remove_file(&partial);
    result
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
    hear(file, &names, config, model, &model_name, None).await
}

/// The model name kept transcripts are named by on this computer.
#[cfg(test)]
pub(crate) fn current_model_name() -> String {
    model_name(&WhisperCliConfig::discover())
}

/// The kept transcript for these names, else one whisper run, kept beside the file. `language`
/// (not English) hears it in that language with whisper's English segments.
async fn hear(
    file: &Path,
    names: &[String],
    config: WhisperCliConfig,
    model: PathBuf,
    model_name: &str,
    language: Option<&str>,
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
    request.language = language.map(str::to_string);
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
            transcript.doubt_noise();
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
    let mut out = Vec::new();
    for (pieces, file) in voice_files(svc, scene) {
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

/// The words every voice of the scene says on the scene's clock, from saved transcripts only
/// (`viewerHeard({saved: true})`): never transcribes; a voice with none yet adds nothing.
pub(crate) fn saved_scene_words(
    svc: &crate::AgentService,
    doc: &Document,
    brief: Option<&Value>,
    scene: &kino_schema::Scene,
) -> Vec<(f64, f64, String)> {
    let mut out = Vec::new();
    for (pieces, file) in voice_files(svc, scene) {
        if let Some(transcript) = saved(&file, doc, brief, &pieces[0].src, false) {
            out.extend(
                kino_audio_plan::speech::speech_words(scene, &pieces, &transcript)
                    .into_iter()
                    .filter(|w| !w.unclear)
                    .map(|w| (w.start, w.end, w.text)),
            );
        }
    }
    out
}

/// Each voice the scene plays (not muted, not a song) with its library file: the pieces of one
/// clip together. Songs (`isMusicFile`) and files outside the library are left out.
fn voice_files<'a>(
    svc: &crate::AgentService,
    scene: &'a kino_schema::Scene,
) -> Vec<(Vec<&'a kino_schema::Layer>, std::path::PathBuf)> {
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
            || kino_audio_plan::common::only_effects(layer)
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
        out.push((pieces, file));
    }
    out
}

#[cfg(test)]
mod call_tests;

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

    #[tokio::test]
    async fn the_multilingual_model_fetch_is_refused_from_tests_and_kept_once_there() {
        let home = std::env::temp_dir().join(format!("kino-langfetch-{}", uuid::Uuid::new_v4()));
        let url = kino_ml::transcribe::MULTILINGUAL_MODEL.url;
        // No web request from a test: refused before any folder or .part file is made.
        assert_eq!(
            fetch_language_model(&home, url).await,
            Err("no downloads here".to_string())
        );
        assert!(!home.exists());
        assert!(model_host("huggingface.co") && model_host("cdn-lfs.hf.co"));
        assert!(!model_host("evil-huggingface.co"));
        // A model already in ~/.kino/models answers without a request.
        let target = home.join(".kino/models/ggml-small.bin");
        std::fs::create_dir_all(target.parent().unwrap()).unwrap();
        std::fs::write(&target, b"model").unwrap();
        assert_eq!(fetch_language_model(&home, url).await, Ok(target));
        // Starting the fetch from a test marks it failed for this run, never fetching.
        start_language_fetch();
        assert!(!language_model_fetching());
        std::fs::remove_dir_all(&home).unwrap();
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
        let missing = hear(&file, &[], config, file.clone(), "test", None)
            .await
            .unwrap_err();
        // A kept language guess is read back; a sure other language is heard in it, English or an
        // unsure guess is not, and a guess with no p counts as sure (`heardOtherLanguage`).
        keep(
            &file,
            ".lang-small",
            &serde_json::json!({ "language": "es", "p": 0.91 }),
        );
        let guess = guess_of(&file, "small").expect("kept guess");
        assert_eq!((guess.language.as_str(), guess.p), ("es", Some(0.91)));
        for (language, p, other) in [
            ("es", Some(0.91), true),
            ("es", None, true),
            ("es", Some(0.3), false),
            ("en", Some(0.99), false),
        ] {
            let guess = LanguageGuess {
                language: language.to_string(),
                p,
            };
            assert_eq!(guess.other_language(), other, "{language} {p:?}");
        }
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
                let heard = hear(&spoken, &[], real.clone(), model, &name, None)
                    .await
                    .expect("whisper ran");
                let text: String = heard.words.iter().map(|w| w.text.to_lowercase()).collect();
                assert!(text.contains("hello"), "{text}");
                let kept = read_kept(&spoken, &sidecar(&spoken, &words_suffix(&name, &[])));
                assert_eq!(kept.expect("kept").words.len(), heard.words.len());
                // With the multilingual model here, one `-l auto -dl` run names the language.
                if let Some((lang_model, _)) = language_setup(&real) {
                    let guess = detect_language(&spoken, &real, &lang_model)
                        .await
                        .expect("detect ran")
                        .expect("a language");
                    assert_eq!(guess.language, "en");
                    assert!(!guess.other_language());
                }
            }
            _ => {
                println!("skipped the real whisper run: whisper-cli, its model or `say` is missing")
            }
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
