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

use kino_audio_plan::beats::analyze_beats;
use kino_audio_plan::sfx::{classify_effect, sound_features};
use kino_ml::{WhisperCliConfig, pcm16_wav_bytes, segments_from_whisper_json};
use kino_schema::{AccentDna, SoundDna};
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

/// Compact music section marker extracted from `song_shape` for act segmentation.
#[derive(Debug, Clone, PartialEq)]
pub(crate) struct MusicSectionSummary {
    pub at: f64,
    pub kind: String,
    pub weight: f64,
}

/// Full serialized audio analysis run immediately after video study on `save` / `measure`
/// (NEVER parallel with video decode or Whisper): BPM, beat grid, cut-to-beat lock and median
/// phase offset, pre-drop silence dropout, Whisper J/L-cut cross-correlation against visual cuts,
/// loudness/dynamic range, Apple SoundAnalysis windows, and up to 8 cut-aligned transient accents
/// with optional 512-d CLAP prototype vectors.
pub(crate) async fn measure_heard_and_sound_dna(
    file: &Path,
    seconds: f64,
    cuts: &[f64],
    data_dir: &Path,
    repo_root: Option<PathBuf>,
) -> Result<(Value, SoundDna, Vec<MusicSectionSummary>), String> {
    let shaped = file.to_path_buf();
    let cuts_owned = cuts.to_vec();
    let data_owned = data_dir.to_path_buf();

    // 1. Decode mono audio once at 22,050 Hz for beat grid, song shape, dropout, and cut transients,
    //    then read loudness report sequentially (never spawning parallel ffmpeg jobs).
    let (
        change,
        sections,
        bpm,
        beat_lock_ratio,
        beat_phase_ms,
        dropout_before_drop,
        lufs,
        dynamic_range_lu,
        raw_accents,
    ) = tokio::task::spawn_blocking(move || {
        let samples = crate::audio_measure::decode_mono_at(&shaped, ANALYSIS_RATE)?;
        let beats = analyze_beats(&samples, f64::from(ANALYSIS_RATE));
        let shape = kino_audio_plan::song_shape::song_shape(
            &samples,
            f64::from(ANALYSIS_RATE),
            Some(&beats),
        );
        let change = loudest_change(&shape);
        let sections = extract_music_sections(&shape);
        let bpm = beats.bpm.unwrap_or(0.0) as f32;
        let (beat_lock_ratio, beat_phase_ms) = compute_beat_lock(&cuts_owned, &beats.beats);
        let dropout_before_drop = detect_dropout_before_drop(&samples, ANALYSIS_RATE, &shape);
        let (lufs, dr) = file_loudness_stats(&shaped);
        let accents = extract_cut_accents(
            &samples,
            ANALYSIS_RATE,
            &cuts_owned,
            None,
            Some(&data_owned),
        );
        Ok::<_, String>((
            change,
            sections,
            bpm,
            beat_lock_ratio,
            beat_phase_ms,
            dropout_before_drop,
            lufs,
            dr,
            accents,
        ))
    })
    .await
    .map_err(|e| e.to_string())??;

    // 2. Serialized Whisper voice detection (never parallel with ffmpeg/CLAP).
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

    // Cross-correlate Whisper voice spans against visual cuts for J/L-cut timing.
    let (jl_lead_ms, jl_trail_ms) = voice
        .as_deref()
        .map(|spans| compute_jl_offsets(cuts, spans))
        .unwrap_or((0.0, 0.0));

    // 3. Serialized Apple SoundAnalysis classification (if available on macOS).
    let sounds = classify_ref_sounds(file, repo_root).await;

    // Refine accent labels with nearest Apple SoundAnalysis label when available.
    let mut accents = raw_accents;
    if let Some(windows) = sounds.as_ref().and_then(Value::as_array) {
        enrich_accent_labels_from_sounds(&mut accents, cuts, windows);
    }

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
    if bpm > 0.0 {
        heard.insert("bpm".into(), json!(round(f64::from(bpm), 1)));
    }
    if beat_lock_ratio > 0.0 {
        heard.insert(
            "beatLock".into(),
            json!(round(f64::from(beat_lock_ratio), 2)),
        );
    }
    if let Some(sounds_val) = sounds {
        heard.insert("sounds".into(), sounds_val);
    }

    let sound_dna = SoundDna {
        bpm: (bpm * 10.0).round() / 10.0,
        beat_lock_ratio,
        beat_phase_ms,
        jl_lead_ms,
        jl_trail_ms,
        dropout_before_drop,
        integrated_lufs: lufs.unwrap_or(-16.0) as f32,
        dynamic_range_lu: dynamic_range_lu.unwrap_or(6.0) as f32,
        accents,
    };

    Ok((Value::Object(heard), sound_dna, sections))
}

/// Extract normalized section markers from `song_shape` output.
pub(crate) fn extract_music_sections(shape: &Value) -> Vec<MusicSectionSummary> {
    let Some(list) = shape["sections"].as_array() else {
        return Vec::new();
    };
    let mut out: Vec<MusicSectionSummary> = list
        .iter()
        .filter_map(|part| {
            let at = part["at"].as_f64().filter(|v| v.is_finite())?;
            let kind = part["kind"].as_str()?.to_string();
            let weight = part["weight"].as_f64().unwrap_or(0.5);
            Some(MusicSectionSummary { at, kind, weight })
        })
        .collect();
    out.sort_by(|a, b| a.at.total_cmp(&b.at));
    out
}

/// Compute cut-to-beat lock ratio `[0, 1]` and median signed phase offset in milliseconds
/// (`negative` = cuts anticipate the beat, `positive` = cuts land after the beat).
pub(crate) fn compute_beat_lock(cuts: &[f64], beats: &[f64]) -> (f32, f32) {
    if cuts.is_empty() || beats.is_empty() {
        return (0.0, 0.0);
    }
    const LOCK_WINDOW_MS: f64 = 85.0;
    let mut locked_deltas = Vec::new();
    for &cut in cuts {
        if !cut.is_finite() {
            continue;
        }
        let Some(&nearest) = beats
            .iter()
            .min_by(|a, b| (*a - cut).abs().total_cmp(&(*b - cut).abs()))
        else {
            continue;
        };
        let delta_ms = (cut - nearest) * 1000.0;
        if delta_ms.abs() <= LOCK_WINDOW_MS {
            locked_deltas.push(delta_ms);
        }
    }
    let ratio = (locked_deltas.len() as f64 / cuts.len() as f64).clamp(0.0, 1.0);
    let phase_ms = if locked_deltas.is_empty() {
        0.0
    } else {
        locked_deltas.sort_by(f64::total_cmp);
        let mid = locked_deltas.len() / 2;
        let med = if locked_deltas.len() % 2 == 1 {
            locked_deltas[mid]
        } else {
            (locked_deltas[mid - 1] + locked_deltas[mid]) * 0.5
        };
        med.clamp(-150.0, 150.0)
    };
    (round(ratio, 3) as f32, round(phase_ms, 1) as f32)
}

/// Cross-correlate Whisper voice spans against visual cut times to measure J-cut lead (audio
/// enters before the visual cut) and L-cut trail (audio continues past the visual cut), in ms.
pub(crate) fn compute_jl_offsets(cuts: &[f64], voice_spans: &[[f64; 2]]) -> (f32, f32) {
    if cuts.is_empty() || voice_spans.is_empty() {
        return (0.0, 0.0);
    }
    let mut leads = Vec::new();
    let mut trails = Vec::new();
    for &cut in cuts {
        if !cut.is_finite() {
            continue;
        }
        for &[start, end] in voice_spans {
            if !start.is_finite() || !end.is_finite() || end <= start {
                continue;
            }
            // J-cut: speech begins 80 ms .. 2000 ms before the visual cut and crosses into the shot.
            let lead = cut - start;
            if (0.08..=2.0).contains(&lead) && end >= cut - 0.02 {
                leads.push(lead * 1000.0);
            }
            // L-cut: speech started before the cut and trails 80 ms .. 2000 ms into the next shot.
            let trail = end - cut;
            if start <= cut - 0.05 && (0.08..=2.0).contains(&trail) {
                trails.push(trail * 1000.0);
            }
        }
    }
    let median_ms = |mut vals: Vec<f64>| -> f32 {
        if vals.is_empty() {
            return 0.0;
        }
        vals.sort_by(f64::total_cmp);
        let m = vals.len() / 2;
        let med = if vals.len() % 2 == 1 {
            vals[m]
        } else {
            (vals[m - 1] + vals[m]) * 0.5
        };
        round(med, 1) as f32
    };
    (median_ms(leads), median_ms(trails))
}

/// Detect pre-drop silence or energy dropout immediately before the loudest music drop/lift.
/// Returns dropout duration in seconds (0.0 when absent).
pub(crate) fn detect_dropout_before_drop(samples: &[f32], sample_rate: u32, shape: &Value) -> f32 {
    if samples.is_empty() || sample_rate == 0 {
        return 0.0;
    }
    // Check explicit song_shape seams first if a dropout/stop precedes a drop section.
    let drop_at = loudest_change(shape).and_then(|c| c["at"].as_f64());
    if let (Some(at), Some(seams)) = (drop_at, shape["seams"].as_array()) {
        for seam in seams {
            let kind = seam["kind"].as_str().unwrap_or("");
            if !matches!(kind, "dropout" | "stop" | "rest") {
                continue;
            }
            let s_at = seam["at"].as_f64().unwrap_or(-1.0);
            let s_dur = seam["duration"]
                .as_f64()
                .or_else(|| seam["to"].as_f64().map(|to| to - s_at))
                .unwrap_or(0.0);
            if s_at < at && at - (s_at + s_dur) <= 0.6 && s_dur >= 0.12 {
                return round(s_dur.clamp(0.12, 2.5), 2) as f32;
            }
        }
    }

    // Fallback: direct 50 ms RMS envelope scan over the 2.5 s window before the loudest drop
    // (or strongest positive RMS jump in the audio).
    let hop = ((sample_rate as usize) / 20).max(1); // 50 ms blocks
    let block_count = samples.len() / hop;
    if block_count < 16 {
        return 0.0;
    }
    let rms_db: Vec<f64> = (0..block_count)
        .map(|b| {
            let slice = &samples[b * hop..(b + 1) * hop];
            let mean_sq = slice
                .iter()
                .map(|&s| f64::from(s) * f64::from(s))
                .sum::<f64>()
                / slice.len() as f64;
            let rms = mean_sq.sqrt();
            if rms > 1e-6 {
                20.0 * rms.log10()
            } else {
                -120.0
            }
        })
        .collect();
    let mut sorted = rms_db.clone();
    sorted.sort_by(f64::total_cmp);
    let ref_db = sorted[(sorted.len() as f64 * 0.85) as usize];
    if ref_db < -45.0 {
        return 0.0;
    }

    let target_block = drop_at
        .map(|t| (t * 20.0).round() as usize)
        .filter(|&b| b >= 6 && b < block_count)
        .unwrap_or_else(|| {
            // Find strongest sudden rise into loud audio (skipping first 1.5 s).
            let mut best_b = 0usize;
            let mut best_jump = 0.0_f64;
            for b in 30..block_count.saturating_sub(4) {
                let before = rms_db[b.saturating_sub(6)..b].iter().sum::<f64>() / 6.0;
                let after = rms_db[b..b + 4].iter().sum::<f64>() / 4.0;
                let jump = after - before;
                if after >= ref_db - 6.0 && jump > best_jump {
                    best_jump = jump;
                    best_b = b;
                }
            }
            best_b
        });
    if target_block < 4 || target_block >= block_count {
        return 0.0;
    }
    let quiet_thresh = ref_db - 12.0;
    // Allow up to 4 blocks (200 ms) of anticipation gap right at the drop boundary.
    let mut cursor = target_block.saturating_sub(1);
    let mut skipped = 0usize;
    while cursor > 0 && rms_db[cursor] > quiet_thresh && skipped < 4 {
        cursor -= 1;
        skipped += 1;
    }
    let mut quiet_blocks = 0usize;
    while cursor > 0 && rms_db[cursor] <= quiet_thresh && quiet_blocks < 50 {
        quiet_blocks += 1;
        cursor -= 1;
    }
    if quiet_blocks >= 3 {
        round((quiet_blocks as f64 * 0.05).clamp(0.15, 2.5), 2) as f32
    } else {
        0.0
    }
}

/// Extract up to 8 cut-aligned transient sound accents from mono PCM audio, optionally computing
/// 512-d CLAP prototype vectors when local CLAP weights exist under `data_dir`.
pub(crate) fn extract_cut_accents(
    samples: &[f32],
    sample_rate: u32,
    cuts: &[f64],
    sound_windows: Option<&[Value]>,
    data_dir: Option<&Path>,
) -> Vec<AccentDna> {
    if samples.is_empty() || sample_rate == 0 || cuts.is_empty() {
        return Vec::new();
    }
    let sr = f64::from(sample_rate);
    let win = ((sample_rate as usize) / 40).max(1); // 25 ms RMS window
    let rms_db_at = |start_idx: usize, len: usize| -> f64 {
        let end = (start_idx + len).min(samples.len());
        if end <= start_idx {
            return -120.0;
        }
        let slice = &samples[start_idx..end];
        let mean_sq = slice
            .iter()
            .map(|&s| f64::from(s) * f64::from(s))
            .sum::<f64>()
            / slice.len() as f64;
        let rms = mean_sq.sqrt();
        if rms > 1e-6 {
            20.0 * rms.log10()
        } else {
            -120.0
        }
    };

    let mut candidates: Vec<(f64, f64, f64, f64)> = Vec::new(); // (cut_t, peak_t, rel_db, dur_s)
    for &cut in cuts {
        if !cut.is_finite() || cut < 0.05 {
            continue;
        }
        let bg_start = ((cut - 1.5).max(0.0) * sr) as usize;
        let bg_end = (((cut + 1.5) * sr) as usize).min(samples.len());
        if bg_end <= bg_start + win * 4 {
            continue;
        }
        let mut bg_blocks = Vec::new();
        let mut idx = bg_start;
        while idx + win <= bg_end {
            bg_blocks.push(rms_db_at(idx, win));
            idx += win;
        }
        bg_blocks.sort_by(f64::total_cmp);
        let bg_med = bg_blocks[bg_blocks.len() / 2];

        // Scan [-0.35s, +0.25s] around cut for peak transient energy.
        let scan_start = ((cut - 0.35).max(0.0) * sr) as usize;
        let scan_end = (((cut + 0.25) * sr) as usize).min(samples.len());
        let mut best_db = -120.0_f64;
        let mut best_idx = scan_start;
        let mut cur = scan_start;
        while cur + win <= scan_end {
            let db = rms_db_at(cur, win);
            if db > best_db {
                best_db = db;
                best_idx = cur;
            }
            cur += win;
        }
        let rel_db = best_db - bg_med;
        if best_db > -36.0 && rel_db >= 4.5 {
            let peak_t = (best_idx as f64 + win as f64 * 0.5) / sr;
            // Measure how long the transient stays above (bg_med + 2 dB).
            let mut active = 1usize;
            let mut probe = best_idx + win;
            while probe + win <= samples.len() && active < 28 {
                if rms_db_at(probe, win) >= bg_med + 2.0 {
                    active += 1;
                    probe += win;
                } else {
                    break;
                }
            }
            let dur_s = (active as f64 * 0.025).clamp(0.08, 0.90);
            candidates.push((cut, peak_t, rel_db, dur_s));
        }
    }

    // Keep top 8 strongest distinct transients (at least 0.4s apart).
    candidates.sort_by(|a, b| b.2.total_cmp(&a.2));
    let mut picked: Vec<(f64, f64, f64, f64)> = Vec::new();
    for cand in candidates {
        if picked.iter().any(|p| (p.1 - cand.1).abs() < 0.4) {
            continue;
        }
        picked.push(cand);
        if picked.len() >= 8 {
            break;
        }
    }
    picked.sort_by(|a, b| a.1.total_cmp(&b.1));

    picked
        .into_iter()
        .map(|(cut_t, peak_t, rel_db, dur_s)| {
            let from = ((peak_t - 0.12).max(0.0) * sr) as usize;
            let to = (((peak_t + dur_s.max(0.35)) * sr) as usize).min(samples.len());
            let slice = if to > from { &samples[from..to] } else { &[] };
            let mut label = sound_features(slice, sr)
                .and_then(|f| classify_effect(&f))
                .map(str::to_string)
                .unwrap_or_else(|| "hit".to_string());
            if let Some(windows) = sound_windows
                && let Some(sn_label) = nearest_sound_label(windows, peak_t)
            {
                label = sn_label;
            }
            let clap_vec = data_dir
                .and_then(|dir| crate::sound_heard::clap_audio(dir, slice, sample_rate))
                .unwrap_or_default();
            AccentDna {
                offset_from_cut_s: round(peak_t - cut_t, 3) as f32,
                dur_s: round(dur_s, 3) as f32,
                rel_db: round(rel_db, 1) as f32,
                label,
                clap_vec,
            }
        })
        .collect()
}

fn nearest_sound_label(windows: &[Value], at: f64) -> Option<String> {
    let best = windows.iter().min_by(|a, b| {
        let ta = a["t"].as_f64().unwrap_or(-99.0);
        let tb = b["t"].as_f64().unwrap_or(-99.0);
        (ta - at).abs().total_cmp(&(tb - at).abs())
    })?;
    let t = best["t"].as_f64().unwrap_or(-99.0);
    if (t - at).abs() > 1.2 {
        return None;
    }
    let tops = best["top"].as_array()?;
    for item in tops {
        let name = item.get(0).and_then(Value::as_str)?;
        let conf = item.get(1).and_then(Value::as_f64).unwrap_or(0.0);
        let lower = name.to_ascii_lowercase();
        if conf >= 0.25
            && !lower.contains("music")
            && !lower.contains("speech")
            && !lower.contains("singing")
        {
            return Some(lower.replace('_', "-"));
        }
    }
    None
}

fn enrich_accent_labels_from_sounds(accents: &mut [AccentDna], cuts: &[f64], windows: &[Value]) {
    if accents.is_empty() || cuts.is_empty() || windows.is_empty() {
        return;
    }
    for (idx, accent) in accents.iter_mut().enumerate() {
        let approx_t = cuts.get(idx).copied().unwrap_or(0.0) + f64::from(accent.offset_from_cut_s);
        if let Some(sn_label) = nearest_sound_label(windows, approx_t) {
            accent.label = sn_label;
        }
    }
}

/// Whole file's integrated loudness (LUFS) and loudness range (LU), none when silent.
fn file_loudness_stats(file: &Path) -> (Option<f64>, Option<f64>) {
    let Ok(Some(sound)) = kino_audio::decode_media_sound(file, LEVEL_RATE) else {
        return (None, None);
    };
    let Ok(report) = kino_audio::analyze_loudness(&sound) else {
        return (None, None);
    };
    let lufs = report
        .integrated_lufs
        .filter(|v| v.is_finite() && *v > -70.0)
        .map(|v| round(v, 1));
    let dr = report
        .loudness_range_lu
        .filter(|v| v.is_finite() && *v >= 0.0)
        .map(|v| round(v, 1));
    (lufs, dr)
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

    #[test]
    fn beat_lock_jl_offsets_dropout_and_cut_transients_measure_deterministically() {
        // 120 BPM beats every 0.5 s; cuts anticipate each beat by 20 ms (-20 ms phase).
        let beats: Vec<f64> = (0..16).map(|i| f64::from(i) * 0.5).collect();
        let cuts = [0.98, 1.98, 2.98, 3.98];
        let (lock, phase_ms) = compute_beat_lock(&cuts, &beats);
        assert!((lock - 1.0).abs() < 1e-3, "lock={lock}");
        assert!(
            (phase_ms - (-20.0)).abs() <= 1.0,
            "expected -20ms phase, got {phase_ms}"
        );

        // J-cut leads by 300 ms before cut at 2.0 s; L-cut trails by 450 ms after cut at 4.5 s.
        let spans = [[1.7, 4.95]];
        let (jl_lead, jl_trail) = compute_jl_offsets(&[2.0, 4.5], &spans);
        assert!((jl_lead - 300.0).abs() <= 1.0, "jl_lead={jl_lead}");
        assert!((jl_trail - 450.0).abs() <= 1.0, "jl_trail={jl_trail}");

        // Pre-drop dropout: 3.0 s audio @ 22050 Hz, steady tone, silent 0.35 s before drop at 2.0 s.
        let sr = 22_050u32;
        let mut pcm = vec![0.0_f32; sr as usize * 3];
        for (i, sample) in pcm.iter_mut().enumerate() {
            let t = i as f64 / f64::from(sr);
            let amp = if (1.65..2.0).contains(&t) {
                0.001
            } else if t >= 2.0 {
                0.7
            } else {
                0.25
            };
            *sample = (amp * (2.0 * std::f64::consts::PI * 220.0 * t).sin()) as f32;
        }
        let shape = json!({ "sections": [{ "at": 2.0, "kind": "drop", "weight": 1.0 }] });
        let dropout = detect_dropout_before_drop(&pcm, sr, &shape);
        assert!(
            (0.25..=0.50).contains(&dropout),
            "expected ~0.35s dropout, got {dropout}"
        );

        // Cut-aligned transient accent: loud burst at 1.95 s (50 ms before cut at 2.0 s).
        let mut transient_pcm = vec![0.02_f32; sr as usize * 4];
        let burst_from = (1.94 * f64::from(sr)) as usize;
        let burst_to = (2.10 * f64::from(sr)) as usize;
        for (i, s) in transient_pcm[burst_from..burst_to].iter_mut().enumerate() {
            let t = i as f64 / f64::from(sr);
            *s = (0.85 * (2.0 * std::f64::consts::PI * 180.0 * t).sin()) as f32;
        }
        let accents = extract_cut_accents(&transient_pcm, sr, &[2.0], None, None);
        assert_eq!(accents.len(), 1);
        assert!(accents[0].rel_db > 10.0, "rel_db={}", accents[0].rel_db);
        assert!(
            accents[0].offset_from_cut_s.abs() <= 0.15,
            "offset={}",
            accents[0].offset_from_cut_s
        );
    }
}
