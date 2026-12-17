//! Checks on a finished render file, ported from `backend/render-validation.mjs`: the file is not
//! empty, `ffprobe` reads it without an error, and its picture size, codec, frame count, frame
//! rate, duration and sound match what was asked. A file with sound gets its loudness (LUFS) and
//! true peak (dBTP) measured; a peak over -1 dBTP is a warning, as in the original, because the
//! file is complete. Lottie and PNG-sequence files are not probed.

use std::path::Path;

use kino_render_gpu::FfmpegPipeConfig;
use kino_render_gpu::export::{ExportArtifact, ExportOutputFormat};
use kino_render_gpu::ffmpeg_pipe::probe_media;
use serde_json::{Map, Value, json};

fn check(status: &str, expected: Value, actual: Value, detail: Option<String>) -> Value {
    let mut entry = json!({ "status": status, "expected": expected, "actual": actual });
    if let Some(detail) = detail {
        entry["detail"] = json!(detail);
    }
    entry
}

fn expected_codec(format: ExportOutputFormat) -> Option<&'static str> {
    Some(match format {
        ExportOutputFormat::Mp4 => "h264",
        ExportOutputFormat::Webm => "vp9",
        ExportOutputFormat::Mov => "prores",
        ExportOutputFormat::Apng => "apng",
        ExportOutputFormat::Gif => "gif",
        ExportOutputFormat::Png => "png",
        ExportOutputFormat::Jpeg => "mjpeg",
        _ => return None,
    })
}

/// Checks `artifact`'s file. `has_audio`: the render mixed a sound track into it. `loudness`: the
/// mix's leveling facts (`targetLufs`, `heldBy`), whose target the file's loudness is checked
/// against. `None` for formats this does not probe.
pub fn check_render_file(
    artifact: &ExportArtifact,
    has_audio: bool,
    loudness: Option<&Value>,
) -> Option<Value> {
    let target_lufs = loudness.and_then(|l| l["targetLufs"].as_f64());
    let held_by = loudness
        .and_then(|l| l["heldBy"].as_str())
        .filter(|w| !w.is_empty());
    let codec = expected_codec(artifact.format)?;
    let path = &artifact.output_path;
    let size = std::fs::metadata(path).map(|m| m.len()).unwrap_or(0);
    let mut checks = Map::new();
    let mut facts = json!({ "sizeBytes": size });
    checks.insert(
        "nonEmpty".into(),
        check(
            if size > 0 { "pass" } else { "fail" },
            json!("non-empty file"),
            json!(size),
            (size == 0).then(|| "The rendered file is empty.".to_string()),
        ),
    );
    if size == 0 {
        return Some(finish(checks, facts));
    }
    let probe = match probe_media(&FfmpegPipeConfig::default(), path) {
        Ok(probe) => probe,
        Err(err) => {
            checks.insert(
                "probeError".into(),
                check(
                    "fail",
                    json!("no ffprobe error"),
                    json!(err.to_string()),
                    Some("ffprobe could not read the file.".to_string()),
                ),
            );
            return Some(finish(checks, facts));
        }
    };
    facts["container"] = json!(probe.format_name);
    facts["duration"] = json!(probe.duration_secs);
    facts["frameCount"] = json!(probe.frame_count);
    facts["fps"] = json!(probe.fps);
    facts["hasAudio"] = json!(probe.has_audio);

    let size_ok = probe.width == Some(artifact.width) && probe.height == Some(artifact.height);
    checks.insert(
        "dimensions".into(),
        check(
            if size_ok { "pass" } else { "fail" },
            json!({ "width": artifact.width, "height": artifact.height }),
            json!({ "width": probe.width, "height": probe.height }),
            (!size_ok).then(|| "The picture size does not match the requested output.".to_string()),
        ),
    );
    let codec_ok = probe
        .video_codec
        .as_deref()
        .is_some_and(|name| name.eq_ignore_ascii_case(codec));
    checks.insert(
        "codec".into(),
        check(
            if codec_ok { "pass" } else { "fail" },
            json!(codec),
            json!(probe.video_codec),
            (!codec_ok).then(|| "The video codec does not match the requested format.".to_string()),
        ),
    );
    if artifact.format.is_video() {
        // Containers report their frame count and rate in the header; a missing one is not checked.
        if let Some(frames) = probe.frame_count {
            let want = artifact.frame_count as u64;
            let ok = frames == want;
            checks.insert(
                "frameCount".into(),
                check(
                    if ok { "pass" } else { "fail" },
                    json!(want),
                    json!(frames),
                    (!ok).then(|| {
                        "The frame count does not match the requested output.".to_string()
                    }),
                ),
            );
        }
        let tolerance = (artifact.fps * 0.005).max(0.01);
        let fps_ok = probe
            .fps
            .is_some_and(|fps| (fps - artifact.fps).abs() <= tolerance);
        checks.insert(
            "frameRate".into(),
            check(
                if fps_ok { "pass" } else { "fail" },
                json!({ "fps": artifact.fps, "tolerance": tolerance }),
                json!(probe.fps),
                (!fps_ok)
                    .then(|| "The frame rate does not match the requested output.".to_string()),
            ),
        );
        let tolerance = (1.0 / artifact.fps.max(1.0) + 0.001).max(0.001);
        let duration_ok = probe
            .duration_secs
            .is_some_and(|d| (d - artifact.duration_secs).abs() <= tolerance);
        checks.insert(
            "duration".into(),
            check(
                if duration_ok { "pass" } else { "fail" },
                json!({ "seconds": artifact.duration_secs, "tolerance": tolerance }),
                json!(probe.duration_secs),
                (!duration_ok).then(|| {
                    "The duration is missing or differs by more than one frame.".to_string()
                }),
            ),
        );
        let audio_ok = probe.has_audio == has_audio;
        checks.insert(
            "audio".into(),
            check(
                if audio_ok { "pass" } else { "fail" },
                json!(has_audio),
                json!(probe.has_audio),
                (!audio_ok)
                    .then(|| "The sound track does not match the rendered scene.".to_string()),
            ),
        );
        if probe.has_audio {
            sound_levels(path, &mut checks, &mut facts, target_lufs, held_by);
        }
    }
    Some(finish(checks, facts))
}

/// A master this far from its loudness target (LU) gets a warning.
const LOUDNESS_MISS_LU: f64 = 0.5;

fn sound_levels(
    path: &Path,
    checks: &mut Map<String, Value>,
    facts: &mut Value,
    target_lufs: Option<f64>,
    held_by: Option<&str>,
) {
    let report = kino_audio::decode_file(path, Some(48_000))
        .map_err(|e| e.to_string())
        .and_then(|audio| kino_audio::analyze_loudness(&audio).map_err(|e| e.to_string()));
    let report = match report {
        Ok(report) => report,
        Err(err) => {
            checks.insert(
                "audioPeak".into(),
                check(
                    "fail",
                    json!("measurable sound levels"),
                    Value::Null,
                    Some(format!("The sound levels could not be measured: {err}")),
                ),
            );
            return;
        }
    };
    let round = |v: Option<f64>| v.map(|v| (v * 10.0).round() / 10.0);
    facts["audioLevels"] = json!({
        "integratedLufs": round(report.integrated_lufs),
        "loudnessRangeLu": round(report.loudness_range_lu),
        "truePeakDbtp": round(report.true_peak_dbtp),
    });
    let ceiling = kino_audio::TRUE_PEAK_TARGET_DBTP;
    let peak = round(report.true_peak_dbtp);
    let over = peak.is_some_and(|p| p > ceiling);
    let detail = peak.filter(|_| over).map(|p| {
        if p > 0.0 {
            format!("The sound's true peak is +{p} dBTP, so it clips.")
        } else {
            format!("The sound's true peak is {p} dBTP, over the web's {ceiling} dBTP.")
        }
    });
    checks.insert(
        "audioPeak".into(),
        check(
            if over { "warn" } else { "pass" },
            json!(format!("true peak at or under {ceiling} dBTP")),
            json!(peak),
            detail,
        ),
    );
    if let (Some(target), Some(lufs)) = (target_lufs, round(report.integrated_lufs)) {
        let off = ((lufs - target) * 10.0).round() / 10.0;
        let missed = off.abs() > LOUDNESS_MISS_LU;
        checks.insert(
            "audioLoudness".into(),
            check(
                if missed { "warn" } else { "pass" },
                json!(format!("{target} LUFS within {LOUDNESS_MISS_LU} LU")),
                json!(lufs),
                missed.then(|| {
                    let why = held_by.map_or(String::new(), |words| {
                        format!(
                            " The gain held so the limiter takes at most 6 dB off the mix outside brief peaks (it would pump past that): {words}."
                        )
                    });
                    format!(
                        "The sound is {lufs} LUFS, {} LU {} than the {target} LUFS target.{why}",
                        off.abs(),
                        if off > 0.0 { "louder" } else { "quieter" }
                    )
                }),
            ),
        );
    }
}

fn finish(checks: Map<String, Value>, facts: Value) -> Value {
    let ok = checks.values().all(|c| c["status"] != "fail");
    json!({ "ok": ok, "method": "ffprobe", "checks": checks, "facts": facts })
}

/// One line for the render reply: "file checks passed", the warned or failed checks, and the
/// sound's levels when it has sound.
pub fn checks_words(validation: &Value) -> String {
    let named = |status: &str| -> Vec<String> {
        validation["checks"]
            .as_object()
            .map(|checks| {
                checks
                    .iter()
                    .filter(|(_, c)| c["status"] == status)
                    .map(|(name, _)| name.clone())
                    .collect()
            })
            .unwrap_or_default()
    };
    let failed = named("fail");
    let warned = named("warn");
    let mut words = if !failed.is_empty() {
        format!("file checks failed: {}", failed.join(", "))
    } else if !warned.is_empty() {
        format!("file checks passed with warnings: {}", warned.join(", "))
    } else {
        "file checks passed".to_string()
    };
    let levels = &validation["facts"]["audioLevels"];
    if levels.is_object() {
        let lufs = levels["integratedLufs"]
            .as_f64()
            .map_or("silent".to_string(), |v| format!("{v} LUFS"));
        let peak = levels["truePeakDbtp"]
            .as_f64()
            .map_or(String::new(), |v| format!(", true peak {v} dBTP"));
        words.push_str(&format!("; sound {lufs}{peak}"));
        let loudness = &validation["facts"]["loudness"];
        if let Some(target) = loudness["targetLufs"].as_f64() {
            let name = loudness["target"].as_str().unwrap_or("");
            let why = loudness["why"]
                .as_str()
                .or(loudness["heldBy"].as_str())
                .map_or(String::new(), |w| format!(": {w}"));
            words.push_str(&format!(" (target {target} {name}{why})"));
        }
    }
    words
}
