//! Post-export validation on a finished render file: checks that the file is non-empty,
//! `ffprobe` reads it cleanly, and its dimensions, codec, frame count, frame rate, duration, and
//! audio match the request. Files with audio also get LUFS and true-peak (dBTP) measurement;
//! peaks above -1 dBTP emit a warning without invalidating the finished file. Lottie and
//! PNG-sequence outputs are not probed.

use std::path::Path;

use kino_render_gpu::FfmpegPipeConfig;
use kino_render_gpu::export::{ExportArtifact, ExportOutputFormat};
use kino_render_gpu::ffmpeg_pipe::{
    AudioMuxInput, PipeVideoFormat, encode_sound_again, probe_media,
};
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

/// Room left under the ceiling when the sound is turned down: encoding it again moves its peaks a
/// little.
const FIT_MARGIN_DB: f64 = 0.2;
/// Encodes tried with only the peaks held before the whole mix is turned down.
const PEAK_ROUNDS: usize = 3;

/// Checks `artifact`'s file. When encoding pushed its sound over the true-peak ceiling, turns
/// down only the moments that went over, in `audio`, the mix it was made from, and encodes that
/// again (the video stream is copied). What is still over after a few rounds is taken off the
/// whole mix, and `facts.soundLoweredDb` says by how much.
pub fn check_and_fit_sound(
    artifact: &mut ExportArtifact,
    audio: Option<&AudioMuxInput>,
    loudness: Option<&Value>,
) -> Option<Value> {
    let first = check_render_file(artifact, audio.is_some(), loudness, 0.0)?;
    let format = match artifact.format {
        ExportOutputFormat::Mp4 => PipeVideoFormat::Mp4,
        ExportOutputFormat::Webm => PipeVideoFormat::Webm,
        // The others keep the mix as it is, limiter and all.
        _ => return Some(first),
    };
    let (Some(audio), Some(_)) = (audio, over_ceiling(&first)) else {
        return Some(first);
    };
    let held = AudioMuxInput {
        path: audio.path.with_extension("held.wav"),
        ..audio.clone()
    };
    let fitted = fit_sound(artifact, format, audio, &held, loudness, first);
    let _ = std::fs::remove_file(&held.path);
    fitted
}

/// How far a checked file's true peak is over the ceiling, in dB.
fn over_ceiling(checked: &Value) -> Option<f64> {
    let peak = checked["checks"]["audioPeak"]["actual"].as_f64()?;
    Some(peak - kino_audio::TRUE_PEAK_TARGET_DBTP).filter(|over| *over > 0.0)
}

fn fit_sound(
    artifact: &mut ExportArtifact,
    format: PipeVideoFormat,
    audio: &AudioMuxInput,
    held: &AudioMuxInput,
    loudness: Option<&Value>,
    first: Value,
) -> Option<Value> {
    let mut checked = first;
    let mut from = audio;
    if let Ok(mut mix) = kino_audio::decode_file(&audio.path, Some(48_000)) {
        for _ in 0..PEAK_ROUNDS {
            let Ok(heard) = kino_audio::decode_file(&artifact.output_path, Some(48_000)) else {
                break;
            };
            let cut = kino_audio::hold_encoded_peaks(
                &mut mix,
                &heard,
                held.start_secs,
                kino_audio::TRUE_PEAK_TARGET_DBTP,
                FIT_MARGIN_DB,
            );
            let format_of = kino_audio::WavSampleFormat::Float32;
            if cut <= 0.0 || kino_audio::write_wav_file(&held.path, &mix, format_of).is_err() {
                break;
            }
            from = held;
            if !encode_again(artifact, format, held, 0.0) {
                return Some(checked);
            }
            checked = check_render_file(artifact, true, loudness, 0.0)?;
            if over_ceiling(&checked).is_none() {
                return Some(checked);
            }
        }
    }
    let Some(over) = over_ceiling(&checked) else {
        return Some(checked);
    };
    let lower = ((over + FIT_MARGIN_DB) * 10.0).round() / 10.0;
    if !encode_again(artifact, format, from, lower) {
        return Some(checked);
    }
    let mut fitted = check_render_file(artifact, true, loudness, lower)?;
    fitted["facts"]["soundLoweredDb"] = json!(lower);
    Some(fitted)
}

/// Writes the file's sound again, `lower` dB down. When that fails the file is as it was.
fn encode_again(
    artifact: &mut ExportArtifact,
    format: PipeVideoFormat,
    audio: &AudioMuxInput,
    lower: f64,
) -> bool {
    let path = artifact.output_path.clone();
    let config = FfmpegPipeConfig::default();
    if let Err(err) = encode_sound_again(
        &config,
        &path,
        format,
        audio,
        artifact.duration_secs,
        -lower,
    ) {
        artifact.warnings.push(err.to_string());
        return false;
    }
    if let Ok(meta) = std::fs::metadata(&path) {
        artifact.size_bytes = meta.len();
    }
    true
}

/// Checks `artifact`'s file. `has_audio`: the render mixed a sound track into it. `loudness`: the
/// mix's leveling facts (`targetLufs`, `heldBy`), whose target the file's loudness is checked
/// against, `lowered` dB under it when the sound was turned down to fit its peaks. `None` for
/// formats this does not probe.
fn check_render_file(
    artifact: &ExportArtifact,
    has_audio: bool,
    loudness: Option<&Value>,
    lowered: f64,
) -> Option<Value> {
    let target_lufs = loudness
        .and_then(|l| l["targetLufs"].as_f64())
        .map(|target| ((target - lowered) * 10.0).round() / 10.0);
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
        if let Some(lower) = validation["facts"]["soundLoweredDb"].as_f64() {
            words.push_str(&format!(
                ", turned down {lower} dB after encoding so its peaks fit"
            ));
        }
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peaks_encoding_adds_are_held_and_the_rest_of_the_mix_keeps_its_loudness() {
        let root = std::env::temp_dir().join(format!("kino-fit-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&root).expect("folder");
        let (wav, video) = (root.join("mix.wav"), root.join("film.mp4"));
        let ffmpeg = |args: &str, out: &Path| {
            let ran = std::process::Command::new(FfmpegPipeConfig::default().ffmpeg_path)
                .args(["-v", "error", "-y"])
                .args(args.split(' '))
                .arg(out)
                .output()
                .expect("ffmpeg runs");
            assert!(ran.status.success(), "{ran:?}");
        };
        // A chord with a sharp crack of noise every 0.8 s, through the limiter an mp4's mix gets.
        let rate = 48_000_usize;
        let mut noise = 1_u32;
        let mut limiter = kino_audio::TruePeakLimiter::new(
            48_000,
            kino_audio::LOSSY_AAC_LIMITER_CEILING_DB,
            5.0,
            50.0,
        );
        let mut mix: Vec<f32> = Vec::new();
        for at in 0..rate * 4 {
            let time = at as f64 / rate as f64;
            let chord: f64 = [220.0, 277.0, 330.0]
                .map(|hz: f64| 0.12 * (std::f64::consts::TAU * hz * time).sin())
                .iter()
                .sum();
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let crack = if at % (rate * 4 / 5) < 96 {
                (f64::from(noise) / f64::from(u32::MAX) - 0.5) * 6.0
            } else {
                0.0
            };
            mix.push(limiter.process_sample(chord + crack, chord + crack).0 as f32);
        }
        let sound = kino_audio::StereoAudio::new(mix.clone(), mix, 48_000, 48_000, 2);
        let float = kino_audio::WavSampleFormat::Float32;
        kino_audio::write_wav_file(&wav, &sound, float).expect("mix written");
        ffmpeg(
            &format!(
                "-f lavfi -i testsrc=size=64x64:rate=10:duration=4 -i {} -c:v libx264 -pix_fmt yuv420p -c:a aac -b:a 192k",
                wav.display()
            ),
            &video,
        );
        let picture = |name: &str| {
            let packets = root.join(name);
            let args = format!("-i {} -map 0:v -c copy -f framemd5", video.display());
            ffmpeg(&args, &packets);
            std::fs::read_to_string(packets).expect("packets")
        };
        let before = picture("before");
        let mut artifact = ExportArtifact {
            job_id: "fit".to_string(),
            output_path: video.clone(),
            format: ExportOutputFormat::Mp4,
            width: 64,
            height: 64,
            fps: 10.0,
            frame_count: 40,
            duration_secs: 4.0,
            size_bytes: 0,
            reused_segments: 0,
            total_segments: 0,
            sidecars: Vec::new(),
            warnings: Vec::new(),
            audit: None,
        };
        let audio = AudioMuxInput {
            path: wav,
            bitrate_kbps: 192,
            start_secs: 0.0,
        };
        let level = |found: &Value| found["facts"]["audioLevels"]["integratedLufs"].as_f64();
        let raw = check_render_file(&artifact, true, None, 0.0).expect("checked");
        assert!(over_ceiling(&raw) > Some(0.5), "{raw}");
        let fitted = check_and_fit_sound(&mut artifact, Some(&audio), None).expect("checked");
        assert_eq!(over_ceiling(&fitted), None, "{fitted}");
        assert_eq!(fitted["checks"]["audioPeak"]["status"], "pass", "{fitted}");
        let quieter = level(&raw).zip(level(&fitted)).map(|(a, b)| a - b);
        assert!(quieter.is_some_and(|lu| lu.abs() <= 0.5), "{raw} {fitted}");
        assert_eq!(fitted["ok"], json!(true), "{fitted}");
        assert_eq!(picture("after"), before, "the video stream is copied");
        assert_eq!(artifact.warnings, Vec::<String>::new());
        assert_eq!(std::fs::read_dir(&root).expect("folder").count(), 4);
        let _ = std::fs::remove_dir_all(&root);
    }
}
