//! What a clip's own sound holds besides words: a laugh, steps, a door, a thud (`footage/sounds.mjs`,
//! `clipSounds`). Measured on this computer with Apple's built-in sound classifier (the kino-measure
//! helper's `--sounds` mode; nothing is downloaded) and kept beside the file as `.sounds-v1`
//! (`{version: 1, windows: [{t, d, top: [[label, confidence]], db}]}`), so a clip is measured
//! once. An answer that says why nothing was measured is not kept.
//!
//! keep_line {sound} reads the windows as named events (`kino_audio_plan::speech::sound_events`).
//! Without the helper (not a Mac, macOS older than 12, no helper built, or
//! KINO_MEASURE_HELPER=none) nothing is measured and the answer says why; nothing is guessed.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use kino_audio_plan::speech::{SoundEventsResult, SoundWindow, sound_events};
use kino_platform::helpers::{HelperDiscovery, HelperKind, MeasureHelper};
use serde_json::{Value, json};

use crate::audio_measure::{decode_mono_at, keep, sidecar};

pub(crate) const SOUNDS_VERSION: u64 = 1;
const RATE: u32 = 16_000;
const SUFFIX: &str = ".sounds-v1";

static ONE_AT_A_TIME: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// The kept windows of a file, when its `.sounds-v1` has this version and a windows list.
fn read_kept(file: &Path) -> Option<Vec<SoundWindow>> {
    let saved: Value = serde_json::from_slice(&std::fs::read(sidecar(file, SUFFIX)).ok()?).ok()?;
    if saved["version"].as_u64() != Some(SOUNDS_VERSION) || !saved["windows"].is_array() {
        return None;
    }
    serde_json::from_value(saved["windows"].clone()).ok()
}

/// The helper that can classify sounds, or why not (`soundHelper`). An old helper prints no
/// `sounds` ability at all; one on macOS before 12 prints `sounds: false`.
fn sound_helper(repo_root: Option<PathBuf>) -> Result<PathBuf, String> {
    if std::env::var("KINO_MEASURE_HELPER").as_deref() == Ok("none") {
        return Err("Apple Vision is turned off (KINO_MEASURE_HELPER=none)".into());
    }
    if !cfg!(target_os = "macos") {
        return Err("Apple Vision is only on macOS".into());
    }
    let Some(helper) = HelperDiscovery::for_current_process(repo_root).resolve(HelperKind::Measure)
    else {
        return Err("the kino-measure helper is not built (npm run desktop:tools, or install the Xcode command line tools)".into());
    };
    let asked = Command::new(&helper)
        .arg("--abilities")
        .stdin(Stdio::null())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("the kino-measure helper could not start: {e}"))?;
    let abilities: Value = serde_json::from_slice(&asked.stdout).unwrap_or(Value::Null);
    match abilities.get("sounds") {
        Some(Value::Bool(true)) => Ok(helper),
        Some(Value::Bool(false)) => Err("the sound classifier needs macOS 12 or later".into()),
        _ => Err(
            "the kino-measure helper is too old to classify sounds (npm run desktop:tools)".into(),
        ),
    }
}

/// Measures a file's sound: its windows, or why they could not be measured.
async fn measure(file: &Path, repo_root: Option<PathBuf>) -> Result<Vec<SoundWindow>, String> {
    let helper = {
        let repo_root = repo_root.clone();
        tokio::task::spawn_blocking(move || sound_helper(repo_root))
            .await
            .map_err(|e| e.to_string())??
    };
    let owned = file.to_path_buf();
    let samples = tokio::task::spawn_blocking(move || decode_mono_at(&owned, RATE))
        .await
        .map_err(|e| e.to_string())?;
    let samples = match samples {
        Ok(samples) => samples,
        // No sound track: nothing to classify, kept as no windows.
        Err(why) if why == "The file has no sound." => return Ok(Vec::new()),
        Err(why) => return Err(why),
    };
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    let windows = MeasureHelper::new(helper)
        .classify_sounds(&bytes, RATE, None)
        .await
        .map_err(|e| format!("the kino-measure helper stopped: {e}"))?;
    Ok(windows
        .into_iter()
        .map(|w| SoundWindow {
            t: w.t,
            d: w.d,
            top: w.top,
            db: Some(w.db),
        })
        .collect())
}

/// The kept or measured windows of a file (`soundsCache.get`).
async fn windows_of(file: &Path, repo_root: Option<PathBuf>) -> Result<Vec<SoundWindow>, String> {
    if let Some(saved) = read_kept(file) {
        return Ok(saved);
    }
    let _one = ONE_AT_A_TIME.lock().await;
    if let Some(saved) = read_kept(file) {
        return Ok(saved);
    }
    let windows = measure(file, repo_root).await?;
    keep(
        file,
        SUFFIX,
        &json!({ "version": SOUNDS_VERSION, "windows": windows }),
    );
    Ok(windows)
}

/// A clip's sound events at `sure` (`clipSounds`): the events, or why the sounds are not measured.
pub(crate) async fn clip_sounds(
    file: &Path,
    repo_root: Option<PathBuf>,
    sure: f64,
) -> Result<SoundEventsResult, String> {
    let windows = windows_of(file, repo_root).await.map_err(|why| {
        if why.is_empty() {
            "the sounds could not be measured".to_string()
        } else {
            why
        }
    })?;
    Ok(sound_events(&windows, sure))
}
