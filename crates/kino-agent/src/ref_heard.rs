//! What a saved reference's sound holds (`heard`): where a voice sings or speaks, the loudest
//! change of its music, the first lines it says and its loudness. Measured once, in the background,
//! when a full check that listens asks (inspire.mjs measureHeardLater, inspire-ytdlp.mjs heard,
//! song-shape.mjs songVoice), and kept on the reference's record, so it never runs again.
//!
//! One job at a time: it waits for the reference job lock (the original's measuring queue) and
//! for the shared whisper lock, runs whisper and FFmpeg at low priority, off the async threads,
//! and gives whisper two minutes. Until it is kept, reference_range counts the reference as
//! `heardPending`. The same background job reads the text of a reference studied before text was
//! kept (`ref_text`), and downloads a YouTube reference again when its kept copy was deleted.

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, UNIX_EPOCH};

use kino_ml::{WhisperCliConfig, pcm16_wav_bytes, segments_from_whisper_json};
use kino_store::AgentState;
use serde_json::{Map, Value, json};

/// The rate whisper hears at (`SPEECH_RATE`).
const SPEECH_RATE: u32 = 16_000;
/// The rate the music's shape is read at (`ANALYSIS_SAMPLE_RATE`).
const ANALYSIS_RATE: u32 = 22_050;
/// The rate loudness is metered at.
const LEVEL_RATE: u32 = 48_000;
/// Whisper hears 15 s pieces: its times drift less in short ones (`songVoice` piece).
const PIECE: f64 = 15.0;
/// The seconds heard when the record has no length (`songVoice` seconds).
const DEFAULT_SECONDS: f64 = 240.0;
/// Whisper gives up after this long (`songVoice` timeoutMs).
const WHISPER_TIMEOUT: Duration = Duration::from_secs(120);
/// The lines kept on the record (`heardLinesKept`).
const LINES_KEPT: usize = 12;
/// A segment whisper is less sure of than this is not a voice (`sungSegments`).
const MIN_P: f64 = 0.4;
/// Spans closer than this join (`joinSpans` gap), and shorter ones are dropped (`joinSpans` min).
const JOIN_GAP: f64 = 3.0;
const MIN_SPAN: f64 = 2.0;
/// What whisper writes over music with no voice in it (`NOT_WORDS`, besides "you" and "mm+"),
/// each with an optional period ("!" after "thanks for watching").
const NOT_WORDS: [&str; 8] = [
    "thank you",
    "thanks for watching",
    "bye",
    "oh",
    "uh",
    "um",
    "ah",
    "hmm",
];

/// The files tried in this process (`heardTried`, by id, size and modified time) and the ids
/// still waiting (`heardPending`).
#[derive(Default)]
struct Queue {
    tried: HashSet<String>,
    pending: HashSet<String>,
}

fn queue() -> &'static Mutex<Queue> {
    static QUEUE: OnceLock<Mutex<Queue>> = OnceLock::new();
    QUEUE.get_or_init(Mutex::default)
}

/// Whether the reference's sound is waiting to be measured (`heardPending`).
pub(crate) fn is_pending(id: &str) -> bool {
    queue()
        .lock()
        .map(|queue| queue.pending.contains(id))
        .unwrap_or(false)
}

/// Whether a record still needs its sound measured: measured, but nothing heard yet, or heard
/// before whisper could listen (`!record.heard || record.heard.voiceLater`).
fn wants_hearing(record: &crate::references::RefRecord) -> bool {
    record.duration > 0.0
        && record
            .heard
            .as_ref()
            .is_none_or(|heard| heard.get("voiceLater").and_then(Value::as_bool) == Some(true))
}

/// Whether a record still needs its text read: studied (it has strips) before the text measure
/// was kept on records, so it has no `fingerprint`.
fn wants_text(record: &crate::references::RefRecord) -> bool {
    record.duration > 0.0 && !record.strips.is_empty() && record.fingerprint.is_none()
}

/// What a full check asks of its saved references in the background: their sound when it
/// listens, their text always; a YouTube reference whose kept copy was deleted is downloaded
/// again unless kino is offline (`ytdlp` None).
pub(crate) struct Later {
    pub listen: bool,
    pub ytdlp: Option<PathBuf>,
    pub repo_root: Option<PathBuf>,
}

impl Later {
    /// What a full check of `svc` asks (`listen`: the check listens).
    pub(crate) fn of(svc: &crate::AgentService, listen: bool) -> Self {
        let ytdlp = (!crate::inspire::is_offline(svc))
            .then(|| crate::ref_fetch::ytdlp_command(svc.config().ytdlp.as_deref()));
        Self {
            listen,
            ytdlp,
            repo_root: svc.config().repo_root.clone(),
        }
    }
}

/// Queues the later measures of each saved reference that needs one, at most once per file in
/// this process: its sound (`savedFingerprints` with `heardLater`) when the check listens, and the
/// text Vision reads on it when it was studied before text was kept. A YouTube reference whose kept
/// copy was deleted is downloaded again into the clip cache (`measureHeard`), not in the pause
/// after YouTube's bot check; a file on this Mac that is gone is left out. One job at a time
/// under the reference job lock. Called by a full check with pixels, before its facts are read.
pub(crate) fn measure_later(data_dir: &Path, state: &AgentState, later: &Later) {
    let Ok(runtime) = tokio::runtime::Handle::try_current() else {
        return;
    };
    for id in crate::references::saved_refs(state).saved {
        let Some(record) = crate::references::read_record(data_dir, &id) else {
            continue;
        };
        let hear = later.listen && wants_hearing(&record);
        let read = wants_text(&record);
        if !hear && !read {
            continue;
        }
        let file = record
            .file
            .as_deref()
            .map(PathBuf::from)
            .filter(|file| file.is_file());
        // A YouTube reference without its copy is downloaded again, once the pause is over.
        let fetch = match (&file, id.strip_prefix("yt:"), &later.ytdlp) {
            (Some(_), _, _) => None,
            (None, Some(video_id), Some(command)) if !crate::ref_fetch::youtube_paused() => {
                Some((video_id.to_string(), command.clone()))
            }
            _ => continue,
        };
        // Tried once per file: its id, size and modified time (a deleted copy by its id).
        let stamp = file
            .as_deref()
            .and_then(|file| std::fs::metadata(file).ok())
            .and_then(|meta| {
                let modified = meta.modified().ok()?.duration_since(UNIX_EPOCH).ok()?;
                Some(format!("{id}@{}:{}", meta.len(), modified.as_nanos()))
            })
            .unwrap_or_else(|| format!("{id}@gone"));
        let (hear, read) = {
            let Ok(mut queue) = queue().lock() else {
                return;
            };
            let hear = hear && queue.tried.insert(format!("heard {stamp}"));
            let read = read && queue.tried.insert(format!("text {stamp}"));
            if hear {
                queue.pending.insert(id.clone());
            }
            (hear, read)
        };
        if !hear && !read {
            continue;
        }
        let data_dir = data_dir.to_path_buf();
        let repo_root = later.repo_root.clone();
        runtime.spawn(async move {
            let _job = crate::ref_fetch::job_lock().lock().await;
            later_job(&data_dir, &id, file, fetch, (hear, read), repo_root).await;
            if let Ok(mut queue) = queue().lock() {
                queue.pending.remove(&id);
            }
        });
    }
}

/// One reference's later measures, under the reference job lock: its copy (downloaded again when
/// `fetch` names the video), then its sound, then its text, each kept on its record.
async fn later_job(
    data_dir: &Path,
    id: &str,
    file: Option<PathBuf>,
    fetch: Option<(String, PathBuf)>,
    (hear, read): (bool, bool),
    repo_root: Option<PathBuf>,
) {
    let fetched = fetch.is_some();
    let file = match (file, fetch) {
        (Some(file), _) => file,
        (None, Some((video_id, command))) => {
            let dir = data_dir.to_path_buf();
            let got = tokio::task::spawn_blocking(move || {
                crate::ref_fetch::fetch_clip(&dir, &video_id, &command, false)
            })
            .await;
            match got {
                Ok(Ok(file)) => file,
                _ => return,
            }
        }
        (None, None) => return,
    };
    let keep = |change: &dyn Fn(&mut crate::references::RefRecord)| {
        if let Some(mut record) = crate::references::read_record(data_dir, id) {
            change(&mut record);
            if fetched {
                record.file = Some(file.to_string_lossy().into_owned());
            }
            let _ = crate::references::write_record(data_dir, &record);
        }
    };
    if hear {
        let seconds = crate::references::read_record(data_dir, id).map_or(0.0, |r| r.duration);
        if let Ok(mut heard) = measure_heard(&file, seconds).await {
            if let Some(sounds) = classify_ref_sounds(&file, repo_root.clone()).await
                && let Some(obj) = heard.as_object_mut()
            {
                obj.insert("sounds".into(), sounds);
            }
            keep(&|record| record.heard = Some(heard.clone()));
        }
    }
    if read {
        let seconds = crate::references::read_record(data_dir, id).map_or(0.0, |r| r.duration);
        let path = file.clone();
        let print = tokio::task::spawn_blocking(move || read_text(&path, seconds, repo_root)).await;
        if let Ok(Some(print)) = print {
            keep(&|record| record.fingerprint = Some(print.clone()));
        }
    }
}

/// The text Vision reads on the first `seconds` (up to 90) of a studied reference, as its study
/// reads it (`ref_text::measure_text`), the picture size from ffprobe. None when it has no picture.
/// Blocking.
fn read_text(
    file: &Path,
    seconds: f64,
    repo_root: Option<PathBuf>,
) -> Option<crate::ref_text::RefFingerprint> {
    let config = kino_render_gpu::FfmpegPipeConfig::default();
    let probe = kino_render_gpu::ffmpeg_pipe::probe_media(&config, file).ok()?;
    let (width, height) = (probe.width?, probe.height?);
    let seconds = seconds.min(crate::ref_text::MEASURE_SECONDS);
    // The study counts its frames of 12 a second; every one of the measured seconds is there.
    let frames = (seconds * 12.0).ceil() as usize;
    Some(crate::ref_text::measure_text(
        file,
        (f64::from(width), f64::from(height)),
        seconds,
        (frames, &[]),
        crate::ref_text::text_helper(repo_root),
    ))
}

/// What the file's sound holds, as the original keeps it (`heard`): `{change: {at, kind} | null,
/// voice: [[from, to]] | null, by: "whisper" | "none", lines?, lufs?}`. An error when its sound
/// cannot be read (nothing is kept then).
pub(crate) async fn measure_heard(file: &Path, seconds: f64) -> Result<Value, String> {
    let shaped = file.to_path_buf();
    let (change, lufs) = tokio::task::spawn_blocking(move || {
        let samples = crate::audio_measure::decode_mono_at(&shaped, ANALYSIS_RATE)?;
        let shape =
            kino_audio_plan::song_shape::song_shape(&samples, f64::from(ANALYSIS_RATE), None);
        Ok::<_, String>((loudest_change(&shape), file_lufs(&shaped)))
    })
    .await
    .map_err(|e| e.to_string())??;
    let config = WhisperCliConfig::discover();
    let (voice, lines) = match crate::transcripts::setup(&config) {
        Ok((model, _)) if config.binary_exists() => {
            match song_voice(file, seconds, &config, &model).await {
                Ok((spans, lines)) => (Some(spans), lines),
                Err(_) => (None, Vec::new()),
            }
        }
        _ => (None, Vec::new()),
    };
    let mut heard = Map::new();
    heard.insert("change".into(), change.unwrap_or(Value::Null));
    heard.insert(
        "by".into(),
        json!(if voice.is_some() { "whisper" } else { "none" }),
    );
    heard.insert("voice".into(), json!(voice));
    if !lines.is_empty() {
        let kept: Vec<Value> = lines.into_iter().take(LINES_KEPT).collect();
        heard.insert("lines".into(), Value::Array(kept));
    }
    if let Some(lufs) = lufs {
        heard.insert("lufs".into(), json!(lufs));
    }
    Ok(Value::Object(heard))
}

/// Run Apple's local `SNClassifySoundRequest` (`kino-measure --sounds`) on a reference file and
/// keep up to 24 compact sound windows for local `spoken` Reel Study labeling. Returns `None` when
/// the helper binary is unavailable, macOS < 12, `KINO_MEASURE_HELPER=none`, or the file has no audio.
async fn classify_ref_sounds(file: &Path, repo_root: Option<PathBuf>) -> Option<Value> {
    if std::env::var("KINO_MEASURE_HELPER").as_deref() == Ok("none") || !cfg!(target_os = "macos") {
        return None;
    }
    let helper = {
        let repo_root = repo_root.clone();
        tokio::task::spawn_blocking(move || {
            let helper = kino_platform::helpers::HelperDiscovery::for_current_process(repo_root)
                .resolve(kino_platform::helpers::HelperKind::Measure)?;
            let out = std::process::Command::new(&helper)
                .arg("--abilities")
                .stdin(std::process::Stdio::null())
                .stderr(std::process::Stdio::null())
                .output()
                .ok()?;
            let abilities: Value = serde_json::from_slice(&out.stdout).ok()?;
            (abilities.get("sounds") == Some(&Value::Bool(true))).then_some(helper)
        })
        .await
        .ok()??
    };
    let owned = file.to_path_buf();
    let samples = tokio::task::spawn_blocking(move || {
        crate::audio_measure::decode_mono_at(&owned, SPEECH_RATE)
    })
    .await
    .ok()?
    .ok()?;
    if samples.is_empty() {
        return None;
    }
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let windows = kino_platform::helpers::MeasureHelper::new(helper)
        .classify_sounds(&bytes, SPEECH_RATE, None)
        .await
        .ok()?;
    let compact: Vec<Value> = windows
        .into_iter()
        .take(24)
        .map(|w| {
            let top: Vec<Value> = w
                .top
                .into_iter()
                .take(3)
                .map(|(label, conf)| json!([label, round(conf, 2)]))
                .collect();
            json!({ "t": round(w.t, 2), "d": round(w.d, 2), "top": top })
        })
        .collect();
    (!compact.is_empty()).then_some(Value::Array(compact))
}

/// The heaviest section of the music that is not its intro or outro, the earliest of equals
/// (`heard` top): `{at, kind}`.
fn loudest_change(shape: &Value) -> Option<Value> {
    let mut parts: Vec<(f64, f64, &str)> = shape["sections"]
        .as_array()?
        .iter()
        .filter_map(|part| {
            let kind = part["kind"].as_str()?;
            let weight = part["weight"].as_f64().filter(|w| w.is_finite())?;
            let at = part["at"].as_f64()?;
            (kind != "intro" && kind != "outro").then_some((weight, at, kind))
        })
        .collect();
    parts.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.total_cmp(&b.1)));
    parts
        .first()
        .map(|(_, at, kind)| json!({"at": at, "kind": kind}))
}

/// The whole file's integrated loudness in LUFS, 1 decimal, none when silent (`measureFileLevels`
/// integratedLufs: over -70).
pub(crate) fn file_lufs(file: &Path) -> Option<f64> {
    let sound = kino_audio::decode_media_sound(file, LEVEL_RATE).ok()??;
    let lufs = kino_audio::analyze_loudness(&sound).ok()?.integrated_lufs?;
    (lufs.is_finite() && lufs > -70.0).then(|| round(lufs, 1))
}

/// Where a voice sings or speaks in the first `seconds` of the file, and the lines it says
/// (`songVoice`): whisper over 15 s pieces, one run, under the shared whisper lock.
async fn song_voice(
    file: &Path,
    seconds: f64,
    config: &WhisperCliConfig,
    model: &Path,
) -> Result<(Vec<[f64; 2]>, Vec<Value>), String> {
    let _one = crate::transcripts::HEARING.lock().await;
    let decoded = file.to_path_buf();
    let samples = tokio::task::spawn_blocking(move || {
        crate::audio_measure::decode_mono_at(&decoded, SPEECH_RATE)
    })
    .await
    .map_err(|e| e.to_string())??;
    let seconds = if seconds > 0.0 {
        seconds
    } else {
        DEFAULT_SECONDS
    };
    let limit = samples
        .len()
        .min((seconds * f64::from(SPEECH_RATE)).round() as usize);
    let step = (PIECE * f64::from(SPEECH_RATE)) as usize;
    let starts: Vec<usize> = (0..limit).step_by(step.max(1)).collect();
    let folder = std::env::temp_dir().join(format!(
        "kino-ref-heard-{}-{}",
        std::process::id(),
        chrono::Utc::now().timestamp_nanos_opt().unwrap_or_default()
    ));
    let result = async {
        std::fs::create_dir_all(&folder).map_err(|e| e.to_string())?;
        let mut files = Vec::new();
        for (index, start) in starts.iter().enumerate() {
            let piece = &samples[*start..(*start + step).min(limit)];
            let path = folder.join(format!("piece-{index}.wav"));
            std::fs::write(&path, pcm16_wav_bytes(piece, SPEECH_RATE))
                .map_err(|e| e.to_string())?;
            files.push(path);
        }
        let model = model.to_string_lossy().into_owned();
        let mut command = tokio::process::Command::new(&config.binary_path);
        command
            .args(["-m", &model, "-l", "en", "-ojf", "-np", "-nfa", "-t", "4"])
            .args(["-sns", "-mc", "0"])
            .args(&files)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true);
        crate::audio_peaks::lower_priority(command.as_std_mut());
        let output = tokio::time::timeout(WHISPER_TIMEOUT, command.output())
            .await
            .map_err(|_| "whisper-cli timed out after 120 seconds".to_string())?
            .map_err(|e| e.to_string())?;
        if !output.status.success() {
            return Err(format!("whisper-cli failed ({})", output.status));
        }
        let mut heard = Vec::new();
        for (index, path) in files.iter().enumerate() {
            let json: Value = std::fs::read(format!("{}.json", path.display()))
                .ok()
                .and_then(|bytes| serde_json::from_slice(&bytes).ok())
                .ok_or_else(|| "whisper-cli wrote no transcript".to_string())?;
            let from = index as f64 * PIECE;
            for segment in segments_from_whisper_json(&json) {
                if !is_sung(&segment.text, segment.p) {
                    continue;
                }
                heard.push((
                    from + segment.from,
                    (from + PIECE).min(from + segment.to),
                    clean_text(&segment.text),
                ));
            }
        }
        Ok(heard)
    }
    .await;
    let _ = std::fs::remove_dir_all(&folder);
    let heard = result?;
    let lines = heard
        .iter()
        .filter(|(_, _, text)| !text.is_empty())
        .map(|(at, to, text)| json!({"at": round(*at, 1), "to": round(*to, 1), "text": text}))
        .collect();
    let spans = join_spans(heard.iter().map(|(from, to, _)| [*from, *to]).collect());
    Ok((spans, lines))
}

/// The text with sound labels (`[Music]`, `(laughs)`) and note marks left out, spaces joined
/// (`sungSegments`' cleaning).
fn clean_text(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(c) = rest.chars().next() {
        let close = match c {
            '[' => Some(']'),
            '(' => Some(')'),
            _ => None,
        };
        if let Some(end) = close.and_then(|close| rest[1..].find(close)) {
            out.push(' ');
            rest = &rest[end + 2..];
            continue;
        }
        out.push(if matches!(c, '♪' | '♫' | '*') {
            ' '
        } else {
            c
        });
        rest = &rest[c.len_utf8()..];
    }
    out.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// A segment whisper heard as words (`sungSegments`): two words with a letter or more, not a word
/// whisper writes over music, sure enough.
fn is_sung(text: &str, p: f64) -> bool {
    let text = clean_text(text);
    let words = text
        .split(' ')
        .filter(|word| word.chars().any(char::is_alphabetic))
        .count();
    words >= 2 && !is_not_words(&text) && p >= MIN_P
}

/// `NOT_WORDS`: a whole text that is a filler whisper writes over music, with its optional
/// period (or `!` after "thanks for watching"), any case; "mm" with more m's too.
fn is_not_words(text: &str) -> bool {
    let lower = text.to_lowercase();
    if lower == "you" {
        return true;
    }
    let bare = lower
        .strip_suffix(if lower.starts_with("thanks for watching") {
            "!"
        } else {
            "."
        })
        .unwrap_or(&lower);
    if bare.len() >= 2 && bare.chars().all(|c| c == 'm') {
        return true;
    }
    NOT_WORDS.contains(&bare)
}

/// Spans joined across gaps of 3 s or less, 2 s long at least, 1 decimal (`joinSpans`).
fn join_spans(mut spans: Vec<[f64; 2]>) -> Vec<[f64; 2]> {
    spans.retain(|[from, to]| to > from);
    spans.sort_by(|a, b| a[0].total_cmp(&b[0]));
    let mut joined: Vec<[f64; 2]> = Vec::new();
    for [from, to] in spans {
        match joined.last_mut() {
            Some(last) if from - last[1] <= JOIN_GAP => last[1] = last[1].max(to),
            _ => joined.push([from, to]),
        }
    }
    joined
        .into_iter()
        .filter(|[from, to]| to - from >= MIN_SPAN)
        .map(|[from, to]| [round(from, 1), round(to, 1)])
        .collect()
}

fn round(value: f64, places: i32) -> f64 {
    let scale = 10f64.powi(places);
    (value * scale).round() / scale
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn whisper_segments_are_kept_and_joined_as_the_original_keeps_them() {
        assert!(is_sung("I will protect them", 0.9));
        assert!(!is_sung("[Music] la", 0.9), "one word after the label");
        assert!(!is_sung("Thank you.", 0.9));
        assert!(!is_sung("Thanks for watching!", 0.9));
        assert!(!is_sung("I will protect them", 0.3), "unsure");
        assert!(is_not_words("Mmmm.") && is_not_words("you") && !is_not_words("you there"));
        assert_eq!(clean_text("♪ (sighs) hold [Music] on * now"), "hold on now");
        assert_eq!(clean_text("open (no close"), "open (no close");
        assert_eq!(
            join_spans(vec![[10.0, 10.5], [0.04, 1.0], [3.5, 4.26]]),
            vec![[0.0, 4.3]]
        );
        let shape = json!({"sections": [
            {"at": 0.0, "kind": "intro", "weight": 9.0},
            {"at": 20.0, "kind": "drop", "weight": 3.0},
            {"at": 12.0, "kind": "lift", "weight": 3.0},
        ]});
        assert_eq!(
            loudest_change(&shape),
            Some(json!({"at": 12.0, "kind": "lift"}))
        );
    }
}
