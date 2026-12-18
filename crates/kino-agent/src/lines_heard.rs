//! `look {mode:"motion", ref:"lines"}`: lines heard (`backend/lines-heard.mjs`). Each line
//! keep_line kept is listened to in the scene's own mix (as export mixes it, master limiter on),
//! only over the line's stretch, with whisper on this computer in the language of the line's own
//! clip. Each row prints the words heard there, their confidence and how many of the line's own
//! words (its clip's transcript over the stretch) are among them, and the words that differ, so a
//! director can see a buried or misheard line without ears. The mix is made in process up to the
//! last line's end; one whisper run per language hears every line in it, one run at a time.
//! Nothing is played.

use std::path::{Path, PathBuf};

use kino_anim::media_playback_range;
use kino_audio::{DecodedClipCache, resample_planar_stereo};
use kino_audio_plan::speech::{GLOSS_LABEL, Transcript, speech_words};
use kino_ml::transcribe::{
    LANG_SURE, MULTILINGUAL_MODEL, is_no_space_language, model_name_from_path,
};
use kino_ml::{WhisperCliConfig, pcm16_wav_bytes, segments_from_whisper_json};
use kino_schema::{Document, Layer, LayerType, Scene};
use kino_store::{AgentCodes, AgentState};
use serde_json::{Value, json};

use crate::AgentService;
use crate::refs::ref_name;
use crate::stage_media::scene_sound;
use crate::types::{AgentError, ToolResponse};

/// A line of this many words or fewer is short: whisper-cli cannot score a given text.
const SHORT_LINE: usize = 3;
/// Seconds of the mix kept around each line, so its first and last word are not clipped.
const MARGIN: f64 = 0.15;
/// Whisper's sample rate.
const SAMPLE_RATE: u32 = 16_000;
/// Rows the answer lists before "and N more".
const MOST_ROWS: usize = 16;

fn round_to(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale + 0.5).floor() / scale
}

fn num(value: f64) -> String {
    format!("{}", value + 0.0)
}

fn fetch_call() -> String {
    format!(
        "look {{mode:\"source\", layer:\"<clip>\"}} on a clip whose voice whisper tags as another language fetches it once ({} MB)",
        (MULTILINGUAL_MODEL.bytes as f64 / 1e6).round()
    )
}

/// A letter, digit or apostrophe kept from `text`, lowercased (`plain`).
fn plain(text: &str) -> String {
    text.to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '\'')
        .collect()
}

/// The units a line is compared by: its words, or its characters for a language written without
/// spaces (`unitsOf`).
pub(crate) fn units_of(text: &str, language: &str) -> Vec<String> {
    if is_no_space_language(language) {
        let joined: String = text.split_whitespace().collect();
        return plain(&joined).chars().map(String::from).collect();
    }
    text.split_whitespace()
        .map(plain)
        .filter(|unit| !unit.is_empty())
        .collect()
}

/// How many of the line's own units are among the units heard (each heard one used once), the
/// line's units not heard, and the heard units not in the line (`unitsMatched`).
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct Matched {
    pub found: usize,
    pub of: usize,
    pub missed: Vec<String>,
    pub extra: Vec<String>,
}

pub(crate) fn units_matched(own: &str, heard: &str, language: &str) -> Matched {
    let mut left = units_of(heard, language);
    let mine = units_of(own, language);
    let mut missed = Vec::new();
    for unit in &mine {
        match left.iter().position(|other| other == unit) {
            Some(at) => {
                left.remove(at);
            }
            None => missed.push(unit.clone()),
        }
    }
    Matched {
        found: mine.len() - missed.len(),
        of: mine.len(),
        missed,
        extra: left,
    }
}

/// A clip's saved language guess (`{language, p}`).
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct Guess {
    pub language: String,
    pub p: f64,
}

/// The language a line is listened in, the others it is also listened in, and why
/// (`listenLanguages`).
pub(crate) fn listen_languages(
    transcript: Option<&Transcript>,
    guess: Option<&Guess>,
) -> (String, Vec<String>, String) {
    let stored = transcript.and_then(|t| t.language.clone());
    let p = transcript
        .and_then(|t| t.language_p)
        .filter(|p| p.is_finite())
        .map(|p| format!(" p {}", num(round_to(p, 2))))
        .unwrap_or_default();
    if let Some(stored) = stored.filter(|s| s != "en") {
        let why = format!("the clip's stored language {stored}{p}");
        return (stored, Vec::new(), why);
    }
    let Some(guess) = guess.filter(|g| g.p.is_finite()) else {
        return (
            "en".into(),
            Vec::new(),
            "no language guess saved for the clip: English".into(),
        );
    };
    let said = format!(
        "language guess {} p {}",
        guess.language,
        num(round_to(guess.p, 2))
    );
    if guess.language == "en" {
        let unsure = if guess.p < LANG_SURE {
            format!(" (under {}: unsure)", num(LANG_SURE))
        } else {
            String::new()
        };
        return ("en".into(), Vec::new(), format!("{said}{unsure}"));
    }
    if guess.p >= LANG_SURE {
        return (
            "en".into(),
            vec![guess.language.clone()],
            format!(
                "{said} (sure) but the clip has no {} transcript yet, so its words are the English read",
                guess.language
            ),
        );
    }
    (
        "en".into(),
        vec![guess.language.clone()],
        format!("{said} (under {}: unsure)", num(LANG_SURE)),
    )
}

/// What another language heard over a line its words were not read in.
#[derive(Debug, Clone, PartialEq)]
pub(crate) enum AlsoHeard {
    Heard {
        language: String,
        heard: String,
        p: Option<f64>,
        model: String,
    },
    Missing {
        language: String,
        missing: String,
    },
}

/// One kept line and, once heard, what was heard (`keptLines`, `hearKeptLines`).
#[derive(Debug, Clone, PartialEq, Default)]
pub(crate) struct KeptLine {
    pub layer: String,
    pub start: f64,
    pub end: f64,
    pub text: String,
    pub words: usize,
    pub language: String,
    pub also: Vec<String>,
    pub why: String,
    pub gloss: Option<String>,
    pub guess: Option<Guess>,
    pub heard: Option<String>,
    pub p: Option<f64>,
    pub model: Option<String>,
    pub matched: Option<Matched>,
    pub missing: Option<String>,
    pub also_heard: Vec<AlsoHeard>,
}

fn is_line_mark(name: &str) -> bool {
    name == "Line up" || name == "Line down"
}

/// The lines keep_line kept on `layer` (its "Line up"/"Line down" stretches, at least 0.2 s),
/// each with its own words from `transcript` (`keptLines`).
pub(crate) fn kept_lines(
    scene: &Scene,
    layer: &Layer,
    transcript: Option<&Transcript>,
    name: &str,
    guess: Option<&Guess>,
) -> Vec<KeptLine> {
    let mut marks = layer.clone();
    marks.animations.retain(|a| is_line_mark(a.name()));
    let stretches: Vec<(f64, f64)> = kino_audio_plan::keep_line::kept_ranges(&marks)
        .into_iter()
        .map(|r| (r.start.max(0.0), r.end.min(scene.duration)))
        .filter(|(start, end)| end - start >= 0.2)
        .collect();
    let (language, also, why) = listen_languages(transcript, guess);
    let words: Vec<_> = transcript
        .map(|t| {
            speech_words(scene, &[layer], t)
                .into_iter()
                .filter(|w| !w.unclear)
                .collect()
        })
        .unwrap_or_default();
    let joiner = if is_no_space_language(&language) {
        ""
    } else {
        " "
    };
    let offset = media_playback_range(layer, scene.duration).map_or(0.0, |r| r.start - r.offset);
    let unsure = guess
        .filter(|g| g.p.is_finite() && g.p < LANG_SURE)
        .cloned();
    stretches
        .into_iter()
        .map(|(start, end)| {
            let own: Vec<&str> = words
                .iter()
                .filter(|w| w.start < end && w.end > start)
                .map(|w| w.text.as_str())
                .collect();
            let gloss: Vec<&str> = transcript
                .and_then(|t| t.english.as_ref())
                .into_iter()
                .flatten()
                .filter(|s| s.start + offset < end && s.end + offset > start)
                .map(|s| s.text.as_str())
                .collect();
            KeptLine {
                layer: name.to_string(),
                start: round_to(start, 2),
                end: round_to(end, 2),
                text: own.join(joiner).trim().to_string(),
                words: own.len(),
                language: language.clone(),
                also: also.clone(),
                why: why.clone(),
                gloss: (!gloss.is_empty()).then(|| gloss.join(" ")),
                guess: unsure.clone(),
                ..KeptLine::default()
            }
        })
        .collect()
}

/// What one whisper run heard in each piece: `(text, p)`, with the model's name, or the reason
/// this computer cannot hear the language (`listenPieces`).
pub(crate) enum Listened {
    Heard {
        model: String,
        heard: Vec<(String, Option<f64>)>,
    },
    Missing(String),
}

/// The model whisper hears `language` with here, or why there is none.
fn model_for(config: &WhisperCliConfig, language: &str) -> Result<PathBuf, String> {
    if language == "en" {
        return crate::transcripts::setup(config)
            .map(|(model, _)| model)
            .map_err(|e| e.split(". ").next().unwrap_or_default().to_string());
    }
    config
        .multilingual_model_path
        .clone()
        .filter(|p| p.is_file())
        .ok_or_else(|| {
            format!(
                "{} is not in ~/.kino/models/ (or KINO_WHISPER_LANG_MODEL), so {language} cannot be heard; {}",
                MULTILINGUAL_MODEL.file,
                fetch_call()
            )
        })
}

/// Whisper over `pieces` (16 kHz mono) in `language`, one run for all of them, in a temporary
/// folder that is removed after (`listenPieces`, `whisperSegments`).
async fn listen_pieces(pieces: &[Vec<f32>], language: &str) -> Result<Listened, String> {
    let config = WhisperCliConfig::discover();
    let model = match model_for(&config, language) {
        Ok(model) => model,
        Err(missing) => return Ok(Listened::Missing(missing)),
    };
    if !config.binary_exists() {
        return Ok(Listened::Missing(format!(
            "whisper-cli was not found ({})",
            config.binary_path.display()
        )));
    }
    let folder = std::env::temp_dir().join(format!(
        "kino-lines-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    let result = async {
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let mut files = Vec::new();
        for (index, samples) in pieces.iter().enumerate() {
            let file = folder.join(format!("piece-{index}.wav"));
            std::fs::write(&file, pcm16_wav_bytes(samples, SAMPLE_RATE))
                .map_err(|e| e.to_string())?;
            files.push(file);
        }
        let mut args: Vec<String> = [
            "-m",
            &model.to_string_lossy(),
            "-l",
            language,
            "-ojf",
            "-np",
            "-nfa",
            "-t",
            "4",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        args.extend(files.iter().map(|f| f.to_string_lossy().into_owned()));
        {
            let _one = crate::transcripts::HEARING.lock().await;
            let output = tokio::process::Command::new(&config.binary_path)
                .args(&args)
                .kill_on_drop(true)
                .output();
            let output = tokio::time::timeout(std::time::Duration::from_secs(300), output)
                .await
                .map_err(|_| "whisper-cli timed out after 300 seconds.".to_string())?
                .map_err(|e| e.to_string())?;
            if !output.status.success() {
                let stderr = String::from_utf8_lossy(&output.stderr);
                return Err(format!(
                    "whisper-cli failed ({}): {}",
                    output.status,
                    stderr.trim().lines().last().unwrap_or("no message")
                ));
            }
        }
        let joiner = if is_no_space_language(language) {
            ""
        } else {
            " "
        };
        let mut heard = Vec::new();
        for file in &files {
            let json: Value = std::fs::read(format!("{}.json", file.display()))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .ok_or_else(|| {
                    "whisper-cli wrote no transcript (is it whisper.cpp 1.7 or newer?).".to_string()
                })?;
            let said: Vec<_> = segments_from_whisper_json(&json)
                .into_iter()
                .filter(|s| s.text.chars().any(char::is_alphanumeric) && !is_sound_tag(&s.text))
                .collect();
            let p = (!said.is_empty())
                .then(|| round_to(said.iter().map(|s| s.p).sum::<f64>() / said.len() as f64, 2));
            let text: Vec<&str> = said.iter().map(|s| s.text.as_str()).collect();
            heard.push((text.join(joiner).trim().to_string(), p));
        }
        Ok(Listened::Heard {
            model: model_name_from_path(&model),
            heard,
        })
    }
    .await;
    let _ = std::fs::remove_dir_all(&folder);
    result
}

/// A segment that is a whole sound tag, such as `[Music]`, `(laughs)` or `*sigh*`.
fn is_sound_tag(text: &str) -> bool {
    let opens = text.starts_with(['[', '(', '*']);
    let closes = text.ends_with([']', ')', '*']);
    opens && closes && text.chars().count() >= 2
}

/// Hears each line of `lines` in the scene's mix (`hearKeptLines`): one listen per language; a
/// line heard in another language than its words were read in is printed beside, not compared.
async fn hear_kept_lines(
    lines: Vec<KeptLine>,
    samples: Option<Vec<f32>>,
) -> Result<Vec<KeptLine>, String> {
    let mut out = lines;
    let Some(samples) = samples.filter(|s| !s.is_empty()) else {
        for line in &mut out {
            line.heard = Some(String::new());
            line.matched = Some(units_matched(&line.text, "", &line.language));
        }
        return Ok(out);
    };
    let mut languages: Vec<String> = Vec::new();
    for line in &out {
        for language in std::iter::once(&line.language).chain(&line.also) {
            if !languages.contains(language) {
                languages.push(language.clone());
            }
        }
    }
    let rate = f64::from(SAMPLE_RATE);
    for language in languages {
        let group: Vec<usize> = (0..out.len())
            .filter(|&i| out[i].language == language || out[i].also.contains(&language))
            .collect();
        let pieces: Vec<Vec<f32>> = group
            .iter()
            .map(|&i| {
                let from =
                    (((out[i].start - MARGIN) * rate).floor().max(0.0) as usize).min(samples.len());
                let to = (((out[i].end + MARGIN) * rate).ceil() as usize)
                    .min(samples.len())
                    .max(from);
                samples[from..to].to_vec()
            })
            .collect();
        let result = listen_pieces(&pieces, &language).await?;
        for (index, &i) in group.iter().enumerate() {
            let line = &mut out[i];
            match &result {
                Listened::Missing(missing) if line.language != language => {
                    line.also_heard.push(AlsoHeard::Missing {
                        language: language.clone(),
                        missing: missing.clone(),
                    });
                }
                Listened::Missing(missing) => line.missing = Some(missing.clone()),
                Listened::Heard { model, heard } => {
                    let (text, p) = heard.get(index).cloned().unwrap_or_default();
                    if line.language != language {
                        line.also_heard.push(AlsoHeard::Heard {
                            language: language.clone(),
                            heard: text,
                            p,
                            model: model.clone(),
                        });
                        continue;
                    }
                    line.matched = Some(units_matched(&line.text, &text, &language));
                    line.heard = Some(text);
                    line.p = p;
                    line.model = Some(model.clone());
                }
            }
        }
    }
    Ok(out)
}

fn quote(text: &str) -> String {
    let text: String = text.replace('"', "'").chars().take(120).collect();
    format!("\"{text}\"")
}

/// The answer: one row per kept line (`linesHeardText`).
pub(crate) fn lines_heard_text(lines: &[KeptLine], scene: &str, language_model: bool) -> String {
    if lines.is_empty() {
        return format!(
            "lines heard {scene}: no kept lines here (keep_line keeps one; this listens to each in the mix)"
        );
    }
    let mut models: Vec<&str> = Vec::new();
    for line in lines {
        let also = line.also_heard.iter().filter_map(|item| match item {
            AlsoHeard::Heard { model, .. } => Some(model.as_str()),
            AlsoHeard::Missing { .. } => None,
        });
        for model in line.model.as_deref().into_iter().chain(also) {
            if !model.is_empty() && !models.contains(&model) {
                models.push(model);
            }
        }
    }
    let mut rows = vec![format!(
        "lines heard {scene}: each kept line's stretch of the scene's mix, heard by whisper on this computer{} in the language of the line's own clip; a line counts as heard only when all its own words are among the words heard",
        if models.is_empty() {
            String::new()
        } else {
            format!(" ({})", models.join(", "))
        }
    )];
    if !language_model {
        rows.push(format!(
            "  {} is not in ~/.kino/models/: each line was read and heard in English and no clip's language was checked (speech in another language reads as English sound-alikes); {}",
            MULTILINGUAL_MODEL.file,
            fetch_call()
        ));
    }
    for line in lines.iter().take(MOST_ROWS) {
        rows.push(line_row(line));
    }
    if lines.len() > MOST_ROWS {
        rows.push(format!("  and {} more", lines.len() - MOST_ROWS));
    }
    rows.join("\n")
}

fn line_row(line: &KeptLine) -> String {
    let no_space = is_no_space_language(&line.language);
    let unit = if no_space { "characters" } else { "words" };
    let joiner = if no_space { "" } else { " " };
    let sure_note = if line.guess.is_some() {
        "; the line's words may be sound-alikes"
    } else {
        ""
    };
    let listened: Vec<&str> = std::iter::once(line.language.as_str())
        .chain(line.also.iter().map(String::as_str))
        .collect();
    let why = if line.why.is_empty() {
        String::new()
    } else {
        format!("; listened in {}: {}", listened.join(" and "), line.why)
    };
    let own = format!(
        "line {} ({}{why}{sure_note}){}",
        if line.text.is_empty() {
            "(no words read)".to_string()
        } else {
            quote(&line.text)
        },
        line.language,
        line.gloss
            .as_deref()
            .map(|gloss| format!(" [{GLOSS_LABEL}: {}]", quote(gloss)))
            .unwrap_or_default()
    );
    let also: String = line
        .also_heard
        .iter()
        .map(|item| match item {
            AlsoHeard::Missing { language, missing } => {
                format!(" \u{b7} in {language} not heard: {missing}")
            }
            AlsoHeard::Heard {
                language, heard, p, ..
            } => format!(
                " \u{b7} in {language} heard {}{} (not compared: the line's words are {})",
                if heard.is_empty() {
                    "nothing".to_string()
                } else {
                    quote(heard)
                },
                p.map(|p| format!(" p {}", num(p))).unwrap_or_default(),
                line.language
            ),
        })
        .collect();
    let span = format!("  {} {}-{} s", line.layer, num(line.start), num(line.end));
    if let Some(missing) = &line.missing {
        return format!("{span}: {own} \u{b7} not heard: {missing}{also}");
    }
    let heard_text = line.heard.as_deref().unwrap_or_default();
    let heard = if heard_text.is_empty() {
        "nothing heard".to_string()
    } else {
        format!(
            "heard {}{}",
            quote(heard_text),
            line.p.map(|p| format!(" p {}", num(p))).unwrap_or_default()
        )
    };
    let matched = line.matched.clone().unwrap_or_default();
    let join = |list: &[String]| quote(&list.join(joiner));
    let verdict = if matched.of == 0 {
        "no words of its own to compare (kept by from and to)".to_string()
    } else if matched.found == matched.of {
        format!(
            "{} of {} {unit} match: the line is heard",
            matched.found, matched.of
        )
    } else if heard_text.is_empty() {
        format!(
            "0 of {} {unit} match: not heard (buried or cut)",
            matched.of
        )
    } else {
        format!(
            "{} of {} {unit} match: heard other words (differ: line {}, heard {}; buried, cut or misheard)",
            matched.found,
            matched.of,
            join(&matched.missed),
            if matched.extra.is_empty() {
                "nothing in their place".to_string()
            } else {
                join(&matched.extra)
            }
        )
    };
    let short = if matched.of > 0 && (1..=SHORT_LINE).contains(&line.words) {
        " \u{b7} p of its own words: none (whisper-cli cannot score a given text: it has no forced alignment)"
    } else {
        ""
    };
    format!("{span}: {heard} \u{b7} {own} \u{b7} {verdict}{short}{also}")
}

/// The clip's language guess saved beside it by the clip readout, when the multilingual model is
/// here (`languageGuessOf`).
fn language_guess_of(file: &Path, config: &WhisperCliConfig) -> Option<Guess> {
    let model = config
        .multilingual_model_path
        .as_ref()
        .filter(|p| p.is_file())?;
    let path = format!("{}.lang-{}", file.display(), model_name_from_path(model));
    let value: Value = serde_json::from_slice(&std::fs::read(path).ok()?).ok()?;
    Some(Guess {
        language: value["language"].as_str()?.to_string(),
        p: value["p"].as_f64()?,
    })
}

/// `look {mode:"motion", ref:"lines"}` (`linesHeardLook`). Reads the project, never writes it.
pub(crate) async fn look_lines(
    svc: &AgentService,
    rev: u64,
    doc: &Document,
    scene: &Scene,
    codes: &AgentCodes,
    state: &AgentState,
) -> Result<ToolResponse, AgentError> {
    let config = WhisperCliConfig::discover();
    let language_model = config
        .multilingual_model_path
        .as_ref()
        .is_some_and(|p| p.is_file());
    let mut lines = Vec::new();
    for layer in &scene.layers {
        if !matches!(layer.layer_type, LayerType::Audio | LayerType::Video)
            || layer.src.is_empty()
            || !layer.animations.iter().any(|a| is_line_mark(a.name()))
        {
            continue;
        }
        let Some(file) = crate::audio_measure::library_file(svc, layer) else {
            continue;
        };
        let mut transcript =
            crate::transcripts::saved(&file, doc, state.brief.as_ref(), &layer.src, true);
        // A clip read only in English, with the multilingual model on this computer: the clip
        // readout's language pass (checks its language once, reads it in a sure other one).
        if language_model
            && let Some(english) = transcript.take_if(|t| {
                t.language
                    .as_deref()
                    .is_none_or(|l| l.is_empty() || l == "en")
            })
        {
            transcript = Some(
                Box::pin(crate::transcripts::heard(
                    &file,
                    doc,
                    state.brief.as_ref(),
                    &layer.src,
                    english,
                ))
                .await,
            );
        }
        let guess = language_guess_of(&file, &config);
        lines.extend(kept_lines(
            scene,
            layer,
            transcript.as_ref(),
            &ref_name(&layer.id, codes),
            guess.as_ref(),
        ));
    }
    lines.sort_by(|a, b| a.start.total_cmp(&b.start));
    let heard = if lines.is_empty() {
        Vec::new()
    } else {
        let until = round_to(
            lines.iter().map(|l| l.end).fold(f64::MIN, f64::max) + MARGIN,
            2,
        );
        let library = svc.media().as_ref().clone();
        let scene_owned = scene.clone();
        let samples =
            tokio::task::spawn_blocking(move || mix_to_speech(&library, &scene_owned, until))
                .await
                .map_err(|e| AgentError::Internal(format!("lines worker failed: {e}")))?;
        let heard = match samples {
            Ok(samples) => hear_kept_lines(lines, samples).await,
            Err(error) => Err(error),
        };
        heard.map_err(|e| {
            let first: String = e
                .lines()
                .next()
                .unwrap_or_default()
                .chars()
                .take(200)
                .collect();
            AgentError::Internal(format!("The lines could not be heard: {first}"))
        })?
    };
    let text = lines_heard_text(&heard, &ref_name(&scene.id, codes), language_model);
    Ok(ToolResponse::ok(
        json!({ "rev": rev, "mode": "motion" }),
        text,
    ))
}

/// The scene's mix (as export mixes it, master limiter on) up to `until` seconds as 16 kHz mono,
/// or `None` when nothing is heard (`sceneMixSamples`).
fn mix_to_speech(
    library: &kino_store::MediaLibrary,
    scene: &Scene,
    until: f64,
) -> Result<Option<Vec<f32>>, String> {
    let made = scene_sound(library, scene, &DecodedClipCache::default_budget());
    if let Some(problem) = made.problems.first() {
        return Err(problem.clone());
    }
    let mut mixer = made.mixer;
    if mixer.tracks().is_empty() {
        return Ok(None);
    }
    let audio = mixer.render_all(scene.duration.min(until));
    let (left, right) =
        resample_planar_stereo(&audio.left, &audio.right, audio.sample_rate, SAMPLE_RATE)
            .map_err(|e| e.to_string())?;
    Ok(Some(
        left.iter()
            .zip(&right)
            .map(|(l, r)| 0.5 * (l + r))
            .collect(),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A line is heard only when all its words are among the words heard; the rest differ.
    #[test]
    fn a_line_counts_only_when_every_word_is_heard() {
        let matched = units_matched("Kill you", "Thank you", "en");
        assert_eq!((matched.found, matched.of), (1, 2));
        assert_eq!(matched.missed, vec!["kill"]);
        assert_eq!(matched.extra, vec!["thank"]);
        let line = KeptLine {
            layer: "Voice".into(),
            start: 1.0,
            end: 2.0,
            text: "Kill you".into(),
            words: 2,
            language: "en".into(),
            why: "no language guess saved for the clip: English".into(),
            heard: Some("Thank you".into()),
            p: Some(0.81),
            model: Some("ggml-small.en".into()),
            matched: Some(matched),
            ..KeptLine::default()
        };
        let text = lines_heard_text(&[line], "s1", true);
        assert!(text.contains("(ggml-small.en)"), "{text}");
        assert!(
            text.ends_with("  Voice 1-2 s: heard \"Thank you\" p 0.81 \u{b7} line \"Kill you\" (en; listened in en: no language guess saved for the clip: English) \u{b7} 1 of 2 words match: heard other words (differ: line \"kill\", heard \"thank\"; buried, cut or misheard) \u{b7} p of its own words: none (whisper-cli cannot score a given text: it has no forced alignment)"),
            "{text}"
        );
        let (language, also, _) = listen_languages(
            None,
            Some(&Guess {
                language: "ja".into(),
                p: 0.9,
            }),
        );
        assert_eq!((language.as_str(), also), ("en", vec!["ja".to_string()]));
    }
}
