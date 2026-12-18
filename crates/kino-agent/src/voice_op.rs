//! isolate_voice {sceneId, layerId, keep?, engine?, amount?} (`backend/agent/voice-operation.mjs`,
//! `backend/voice/media.mjs`, `isolate.mjs`, `stem-levels.mjs`): splits the sound of an audio or
//! video layer into voice and background on this computer, adds the result to the media library
//! and points the layer at it.
//!
//! The engines are kino-ml's: DPDFNet (when ONNX Runtime and dpdfnet2_48khz_hr.onnx are on this
//! computer; the app never downloads the model), Apple's sound isolation (the kino-voice helper)
//! and RNNoise, which always works. "auto" takes the first that can run and says in the receipt
//! why it skipped one. The sound is read once at 48 kHz (the average of its channels, as the
//! engines get it); the background keeps the source's channels (original minus voice). FFmpeg
//! jobs run one after another. A video keeps its picture (copied as it is): only its sound track
//! is new. keep "both" also adds an audio layer that plays the background, right above the layer.
//! The stems are kept in the stem cache (`voice_cache.rs`), and the library file made from each
//! is reused while it is still there; `cached` says both were.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Instant;

use kino_anim::playback::{media_playback_range, media_sound_time};
use kino_ml::MlError;
use kino_ml::voice::{
    AppleVoiceIsolator, DPDFNET_MODEL, EngineAvailability, VOICE_SAMPLE_RATE, VoiceIsolationEngine,
    VoiceIsolationOptions, VoiceIsolator,
};
use kino_ops::{OperationContext, UploadedMediaRecord, apply_operations};
use kino_platform::helpers::{HelperDiscovery, HelperKind, VoiceHelper, VoiceIsolationMode};
use kino_render_gpu::FfmpegPipeConfig;
use kino_schema::{Document, LayerType};
use kino_store::parse_media_source;
use serde_json::{Value, json};

use crate::reach_ops::Reached;

pub const HELP: &str = "isolate_voice {layer, keep?:\"voice\"|\"background\"|\"both\", engine?:\"auto\"|\"dpdfnet\"|\"apple\"|\"rnnoise\", amount?:1}: splits the sound of an audio or video layer into voice and background on this computer and points the layer at the kept part (a video keeps its picture). keep \"both\" keeps the voice on the layer and adds an audio layer <layer>-background right above it with the same Play settings and volume. amount 0 to 1: how much of the other sound the voice loses (1 keeps only the voice). engine \"auto\" uses DPDFNet when its model is on this computer, else Apple's sound isolation, else RNNoise (works everywhere). The receipt's voice gives the engine, seconds and the levels measured before and after.";

/// The sample rate the receipt's levels are measured at (`voice-operation.mjs LEVEL_RATE`).
const LEVEL_RATE: u32 = 16_000;
const KEEPS: [&str; 3] = ["voice", "background", "both"];
const ENGINES: [&str; 4] = ["auto", "dpdfnet", "apple", "rnnoise"];
const WINDOW_S: f64 = 0.1;
const WORD_DB: f64 = 10.0;
const GAP_DB: f64 = 25.0;

/// JavaScript's Math.round to one decimal (halves round up).
fn round1(value: f64) -> f64 {
    let rounded = (value * 10.0 + 0.5).floor() / 10.0;
    if rounded == 0.0 { 0.0 } else { rounded }
}

fn engine_name(engine: VoiceIsolationEngine) -> &'static str {
    match engine {
        VoiceIsolationEngine::Auto => "auto",
        VoiceIsolationEngine::Dpdfnet => "dpdfnet",
        VoiceIsolationEngine::Apple => "apple",
        VoiceIsolationEngine::Rnnoise => "rnnoise",
    }
}

fn ml_message(error: &MlError) -> String {
    match error {
        MlError::RuntimeUnavailable(text)
        | MlError::ModelUnavailable(text)
        | MlError::ToolUnavailable(text)
        | MlError::InvalidInput(text)
        | MlError::Ml(text) => text.clone(),
        other => other.to_string(),
    }
}

// ---------------------------------------------------------------- levels (stem-levels.mjs)

fn db(power: f64) -> f64 {
    if power > 0.0 {
        10.0 * power.log10()
    } else {
        -120.0
    }
}

/// Mean power of each 100 ms window of `samples` from second `from` to `to`.
fn windows(samples: &[f32], rate: f64, from: f64, to: f64) -> Vec<f64> {
    let size = ((rate * WINDOW_S).round() as usize).max(1);
    let end = samples.len().min((to * rate).round().max(0.0) as usize);
    let mut at = (from * rate).round().max(0.0) as usize;
    let mut out = Vec::new();
    while at + size <= end {
        let sum: f64 = samples[at..at + size]
            .iter()
            .map(|v| (*v as f64) * (*v as f64))
            .sum();
        out.push(sum / size as f64);
        at += size;
    }
    out
}

fn mean_db(powers: &[f64]) -> f64 {
    db(powers.iter().sum::<f64>() / (powers.len().max(1) as f64))
}

/// The receipt's line for the stretch `from`..`to` (file seconds): the clip's sound in the gaps
/// between words and the voice in the words, before (`original`) and after (`voice`).
pub fn stem_levels_line(original: &[f32], voice: &[f32], rate: f64, from: f64, to: f64) -> String {
    let before = windows(original, rate, from, to);
    let after = windows(voice, rate, from, to);
    let count = before.len().min(after.len());
    if count == 0 {
        return "levels not measured (no sound in the stretch the layer plays)".into();
    }
    let loudest = after[..count]
        .iter()
        .map(|p| db(*p))
        .fold(f64::NEG_INFINITY, f64::max);
    let (mut word, mut gap) = (Vec::new(), Vec::new());
    for (index, power) in after[..count].iter().enumerate() {
        let level = db(*power);
        if level >= loudest - WORD_DB {
            word.push(index);
        } else if level <= loudest - GAP_DB {
            gap.push(index);
        }
    }
    let pick = |list: &[f64], indexes: &[usize]| -> f64 {
        round1(mean_db(
            &indexes.iter().map(|i| list[*i]).collect::<Vec<_>>(),
        ))
    };
    let seconds = |n: usize| round1(n as f64 * WINDOW_S);
    let gaps = if gap.is_empty() {
        "no gaps between words".to_string()
    } else {
        let (b, a) = (pick(&before, &gap), pick(&after, &gap));
        format!(
            "clip sound in the gaps {b} dBFS before, {a} after ({} dB down, on {} s of gaps)",
            round1(b - a),
            seconds(gap.len())
        )
    };
    let words = if word.is_empty() {
        "no words found".to_string()
    } else {
        let (b, a) = (pick(&before, &word), pick(&after, &word));
        format!(
            "voice in the words {b} dBFS before, {a} after ({} dB, on {} s of words)",
            round1(a - b),
            seconds(word.len())
        )
    };
    format!("file {}-{} s: {gaps}; {words}", round1(from), round1(to))
}

// ---------------------------------------------------------------- FFmpeg

fn run(tool: &Path, args: &[String]) -> Result<Vec<u8>, String> {
    let out = Command::new(tool)
        .args(args)
        .stdin(Stdio::null())
        .output()
        .map_err(|e| format!("{} could not start: {e}", tool.display()))?;
    if !out.status.success() {
        let said = String::from_utf8_lossy(&out.stderr);
        return Err(format!(
            "{} failed: {}",
            tool.file_name().unwrap_or_default().to_string_lossy(),
            said.trim().lines().last().unwrap_or("no message")
        ));
    }
    Ok(out.stdout)
}

fn strings(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

/// The source's sound channels (1 or 2) and how many seconds after the file's start its first
/// sound track starts (`isolate.mjs probeSound`, `media.mjs soundLead`); None without sound.
fn probe_sound(tools: &FfmpegPipeConfig, file: &Path) -> Result<Option<(u32, f64)>, String> {
    let mut args = strings(&[
        "-v",
        "error",
        "-select_streams",
        "a:0",
        "-show_entries",
        "stream=channels,start_time:format=start_time",
        "-of",
        "json",
    ]);
    args.push(file.display().to_string());
    let text = run(&tools.ffprobe_path, &args)?;
    let probe: Value = serde_json::from_slice(&text).unwrap_or(Value::Null);
    let Some(stream) = probe.pointer("/streams/0") else {
        return Ok(None);
    };
    let number = |v: Option<&Value>| {
        v.and_then(|v| {
            v.as_str()
                .and_then(|s| s.parse::<f64>().ok())
                .or(v.as_f64())
        })
    };
    let channels = stream
        .get("channels")
        .and_then(Value::as_u64)
        .unwrap_or(1)
        .clamp(1, 2) as u32;
    let lead = match number(stream.get("start_time")) {
        Some(sound) => sound - number(probe.pointer("/format/start_time")).unwrap_or(0.0),
        None => 0.0,
    };
    Ok(Some((channels, if lead > 0.0005 { lead } else { 0.0 })))
}

/// The original as the background keeps it: 48 kHz float, mono or stereo.
fn original_chain(channels: u32) -> String {
    format!(
        "aresample={VOICE_SAMPLE_RATE},aformat=sample_fmts=flt:channel_layouts={}",
        if channels == 1 { "mono" } else { "stereo" }
    )
}

/// The mono copy the engines get (the channels' average), as an FFmpeg filter.
fn mono_mix(channels: u32) -> String {
    let pan = if channels == 1 {
        ""
    } else {
        ",pan=mono|c0=0.5*c0+0.5*c1"
    };
    format!("{}{pan}", original_chain(channels))
}

/// Mono float samples of `file`'s first sound track at `rate`, through `filter` when given.
fn decode(
    tools: &FfmpegPipeConfig,
    file: &Path,
    rate: u32,
    filter: Option<&str>,
) -> Result<Vec<f32>, String> {
    let mut args = strings(&["-hide_banner", "-nostdin", "-v", "error", "-i"]);
    args.push(file.display().to_string());
    args.extend(strings(&["-map", "0:a:0"]));
    if let Some(filter) = filter {
        args.extend(["-af".to_string(), format!("{filter},aresample={rate}")]);
    }
    args.extend(strings(&["-ac", "1", "-ar"]));
    args.extend([rate.to_string(), "-f".into(), "f32le".into(), "-".into()]);
    let bytes = run(&tools.ffmpeg_path, &args)?;
    Ok(bytes
        .as_chunks::<4>()
        .0
        .iter()
        .map(|b| f32::from_le_bytes(*b))
        .collect())
}

fn write_raw(path: &Path, samples: &[f32]) -> Result<(), String> {
    let bytes: Vec<u8> = samples.iter().flat_map(|v| v.to_le_bytes()).collect();
    std::fs::write(path, bytes).map_err(|e| format!("The voice stem could not be written: {e}"))
}

/// A 48 kHz mono 32-bit float WAV file (what kino-voice reads).
fn write_wav(path: &Path, samples: &[f32]) -> Result<(), String> {
    let data = (samples.len() * 4) as u32;
    let mut bytes = Vec::with_capacity(44 + data as usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + data).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&3u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&VOICE_SAMPLE_RATE.to_le_bytes());
    bytes.extend_from_slice(&(VOICE_SAMPLE_RATE * 4).to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&32u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data.to_le_bytes());
    bytes.extend(samples.iter().flat_map(|v| v.to_le_bytes()));
    std::fs::write(path, bytes).map_err(|e| format!("The sound could not be written: {e}"))
}

// ---------------------------------------------------------------- Apple's sound isolation

/// kino-voice (Apple AUSoundIsolation, high-quality mode) for kino-ml's isolator.
struct AppleHelper {
    binary: Option<PathBuf>,
    tools: FfmpegPipeConfig,
    work: PathBuf,
    runtime: tokio::runtime::Handle,
    /// The mode and macOS kino-voice reported on its last run (`isolate.mjs runApple` variant).
    ran: std::sync::Mutex<Option<(String, String)>>,
}

impl AppleVoiceIsolator for AppleHelper {
    fn is_available(&self) -> bool {
        cfg!(target_os = "macos") && self.binary.as_ref().is_some_and(|p| p.is_file())
    }

    fn unavailable_reason(&self) -> Option<String> {
        (!self.is_available()).then(|| {
            "Apple voice isolation needs kino's kino-voice helper on a Mac, and it was not found."
                .to_string()
        })
    }

    fn isolate_48khz_mono(
        &self,
        samples: &[f32],
        _cancel: &AtomicBool,
    ) -> Result<Vec<f32>, MlError> {
        let binary = self
            .binary
            .clone()
            .ok_or_else(|| MlError::ToolUnavailable("kino-voice was not found.".into()))?;
        let (input, output) = (self.work.join("input.wav"), self.work.join("raw.wav"));
        write_wav(&input, samples).map_err(MlError::Ml)?;
        let result = self
            .runtime
            .block_on(VoiceHelper::new(binary).isolate(
                &input,
                &output,
                VoiceIsolationMode::HighQuality,
                None,
            ))
            .map_err(|e| MlError::Ml(format!("Apple voice isolation could not run: {e}")))?;
        if let Ok(mut ran) = self.ran.lock() {
            *ran = Some((result.mode, result.mac_os));
        }
        let voice = decode(&self.tools, &output, VOICE_SAMPLE_RATE, None).map_err(MlError::Ml);
        let _ = std::fs::remove_file(&input);
        let _ = std::fs::remove_file(&output);
        voice
    }
}

// ---------------------------------------------------------------- the stems

struct Stems {
    engine: &'static str,
    note: Option<String>,
    voice: PathBuf,
    background: PathBuf,
    /// The stem cache folder they are in.
    folder: PathBuf,
    /// True when they were already in the cache.
    cached: bool,
}

/// What made an engine's stems, for the cache key (`isolate.mjs isolateWith` engineId). Apple's
/// audio unit can change with macOS, so a new Darwin version makes new stems. The native RNNoise
/// is nnnoiseless, not FFmpeg's arnndn with std.rnnn, so its stems are kept apart.
fn engine_id(engine: VoiceIsolationEngine) -> String {
    match engine {
        VoiceIsolationEngine::Dpdfnet => format!("{}@{}", DPDFNET_MODEL.file, DPDFNET_MODEL.sha256),
        VoiceIsolationEngine::Apple => {
            format!("kino-voice high-quality darwin {}", darwin_major())
        }
        _ => RNNOISE_VARIANT.to_string(),
    }
}

/// The native RNNoise (`nnnoiseless` 0.5.2): its engine id and engine-lags.json variant.
const RNNOISE_VARIANT: &str = "nnnoiseless@0.5.2";

/// The Darwin kernel's major version (`os.release().split(".")[0]`).
fn darwin_major() -> String {
    // SAFETY: uname fills a zeroed utsname; its release field is a NUL-terminated C string.
    let release = unsafe {
        let mut name: libc::utsname = std::mem::zeroed();
        if libc::uname(&mut name) != 0 {
            return "0".into();
        }
        std::ffi::CStr::from_ptr(name.release.as_ptr())
            .to_string_lossy()
            .to_string()
    };
    release.split('.').next().unwrap_or("0").to_string()
}

/// The stem.json written beside the stems (`isolate.mjs` stem).
#[allow(clippy::too_many_arguments)]
fn stem_record(
    engine: &str,
    details: Option<(String, String)>,
    amount: f64,
    frames: usize,
    file: &Path,
    source_sha256: &str,
    channels: u32,
    alignment: (usize, bool, f64),
) -> Value {
    let credit = match engine {
        "dpdfnet" => "DPDFNet by Ceva (Apache-2.0) through ONNX Runtime (MIT)",
        "apple" => "Apple AUSoundIsolation (macOS)",
        _ => "RNNoise by Xiph.Org and Mozilla (BSD-3-Clause) through nnnoiseless (BSD-3-Clause)",
    };
    let (lag, measured, strength) = alignment;
    json!({
        "format": crate::voice_cache::STEM_FORMAT, "engine": engine,
        "engineDetails": details.map(|(mode, mac_os)| json!({ "mode": mode, "macOS": mac_os })),
        "amount": amount, "sampleRate": VOICE_SAMPLE_RATE,
        "duration": frames as f64 / VOICE_SAMPLE_RATE as f64,
        "source": { "name": file.file_name().unwrap_or_default().to_string_lossy(), "sha256": source_sha256 },
        "voice": { "file": "voice.flac", "channels": 1 },
        "background": { "file": "background.flac", "channels": channels },
        "alignment": { "lag": lag, "measured": measured, "strength": (strength * 1000.0).round() / 1000.0 },
        "createdAt": chrono::Utc::now().to_rfc3339_opts(chrono::SecondsFormat::Millis, true),
        "credit": credit,
    })
}

/// What to say when `engine` cannot run here (`voice-operation.mjs nextStep`).
fn refusal(engine: &str, said: String, code: &str, engines: &[EngineAvailability]) -> String {
    let auto = engines
        .iter()
        .find(|e| e.available)
        .map_or("rnnoise", |e| engine_name(e.engine));
    let offline = engines
        .iter()
        .find(|e| e.available && e.engine != VoiceIsolationEngine::Dpdfnet)
        .map_or("rnnoise", |e| engine_name(e.engine));
    let next = match code {
        "model" => format!(
            "Send engine:\"{offline}\" (engine:\"auto\" uses {offline} here until the model is on this computer), or put {} in the data folder's models folder (this app does not download it).",
            DPDFNET_MODEL.file
        ),
        "unavailable" => format!(
            "Send engine:\"auto\" (it uses {auto} on this computer) or engine:\"rnnoise\", which works everywhere."
        ),
        _ if engine == "rnnoise" => {
            "Check that FFmpeg works (kino status shows the media tools).".to_string()
        }
        _ => "Send engine:\"rnnoise\", which works offline on every computer.".to_string(),
    };
    let said = said.trim_end_matches('.');
    format!("{said}. {next}")
}

/// Splits `file`'s sound with `engine` into voice.flac and background.flac in the stem cache
/// `cache` (`isolate.mjs isolateVoice`): an engine's finished folder for this file and amount is
/// used as it is; otherwise the stems are made in a `.work-` folder renamed into place last.
#[allow(clippy::too_many_arguments)]
fn make_stems(
    svc_data: &Path,
    tools: &FfmpegPipeConfig,
    file: &Path,
    channels: u32,
    engine: &str,
    amount: f64,
    cache: &Path,
    runtime: tokio::runtime::Handle,
) -> Result<Stems, String> {
    std::fs::create_dir_all(cache)
        .map_err(|e| format!("The voice stem folder could not be made: {e}"))?;
    let source_sha256 = crate::voice_cache::file_sha256(file)?;
    let work = cache.join(format!(".work-{}", uuid::Uuid::new_v4().simple()));
    let apple = Arc::new(AppleHelper {
        binary: HelperDiscovery::for_current_process(None).resolve(HelperKind::Voice),
        tools: tools.clone(),
        work: work.clone(),
        runtime,
        ran: std::sync::Mutex::new(None),
    });
    let isolator = VoiceIsolator::new()
        .with_model_dir(svc_data.join("models"))
        .with_apple_isolator(apple.clone());
    let engines = isolator.available_engines();
    let made = run_engines(
        &isolator,
        &engines,
        &apple,
        tools,
        file,
        channels,
        engine,
        amount,
        cache,
        &source_sha256,
        &work,
    );
    let _ = std::fs::remove_dir_all(&work);
    made
}

/// The engines in `engine`'s order (one, or "auto"'s three) until one gives stems.
#[allow(clippy::too_many_arguments)]
fn run_engines(
    isolator: &VoiceIsolator,
    engines: &[EngineAvailability],
    apple: &AppleHelper,
    tools: &FfmpegPipeConfig,
    file: &Path,
    channels: u32,
    engine: &str,
    amount: f64,
    cache: &Path,
    source_sha256: &str,
    work: &Path,
) -> Result<Stems, String> {
    let mut samples: Option<Vec<f32>> = None;
    let candidates: &[VoiceIsolationEngine] = match engine {
        "dpdfnet" => &[VoiceIsolationEngine::Dpdfnet],
        "apple" => &[VoiceIsolationEngine::Apple],
        "rnnoise" => &[VoiceIsolationEngine::Rnnoise],
        _ => &[
            VoiceIsolationEngine::Dpdfnet,
            VoiceIsolationEngine::Apple,
            VoiceIsolationEngine::Rnnoise,
        ],
    };
    let mut skipped = Vec::new();
    let mut last = None;
    let cancel = AtomicBool::new(false);
    for &candidate in candidates {
        let name = engine_name(candidate);
        let status = engines.iter().find(|e| e.engine == candidate);
        if let Some(reason) = status
            .filter(|e| !e.available)
            .and_then(|e| e.reason.clone())
        {
            let code = if candidate == VoiceIsolationEngine::Dpdfnet
                && status.and_then(|e| e.model_downloaded) == Some(false)
                && !reason.contains("ONNX")
            {
                "model"
            } else {
                "unavailable"
            };
            let reason = if code == "model" {
                format!(
                    "The DPDFNet voice model ({}) is not on this computer",
                    DPDFNET_MODEL.file
                )
            } else {
                reason
            };
            if engine != "auto" {
                return Err(refusal(engine, reason, code, engines));
            }
            skipped.push(format!("{name}: {}.", reason.trim_end_matches('.')));
            continue;
        }
        let note = || (!skipped.is_empty()).then(|| format!("Skipped {}", skipped.join(" ")));
        let key = crate::voice_cache::stem_key(source_sha256, name, &engine_id(candidate), amount);
        let folder = cache.join(&key);
        if let Some(hit) = crate::voice_cache::cached(&folder) {
            return Ok(Stems {
                engine: name,
                note: note(),
                voice: hit.voice,
                background: hit.background,
                folder,
                cached: true,
            });
        }
        if samples.is_none() {
            samples = Some(decode(
                tools,
                file,
                VOICE_SAMPLE_RATE,
                Some(&mono_mix(channels)),
            )?);
        }
        let samples = samples.as_deref().unwrap_or_default();
        if samples.is_empty() {
            return Err(format!(
                "{} has no sound to isolate.",
                file.file_name().unwrap_or_default().to_string_lossy()
            ));
        }
        std::fs::create_dir_all(work)
            .map_err(|e| format!("A work folder could not be made: {e}"))?;
        let options = VoiceIsolationOptions {
            engine: candidate,
            amount: amount as f32,
            ..Default::default()
        };
        match isolator.isolate_48khz_mono(samples, &options, &cancel, None) {
            Ok(mut result) => {
                // A silent output has nothing to measure, so the delay last measured for this
                // engine on this computer is used instead (engine-lags.json; the native engines
                // are not late by default, nnnoiseless included).
                let ran = apple.ran.lock().ok().and_then(|r| r.clone());
                let variant = match candidate {
                    VoiceIsolationEngine::Dpdfnet => {
                        format!("{}@{}", DPDFNET_MODEL.file, &DPDFNET_MODEL.sha256[..12])
                    }
                    VoiceIsolationEngine::Apple => ran
                        .clone()
                        .map_or_else(String::new, |(mode, mac_os)| format!("{mode} {mac_os}")),
                    _ => RNNOISE_VARIANT.to_string(),
                };
                let lag_key = format!("{name} {variant}");
                let measured = result.unaligned.is_none();
                let lag = if measured {
                    crate::voice_cache::remember_lag(cache, &lag_key, result.lag_samples);
                    result.lag_samples
                } else {
                    let lags = crate::voice_cache::remembered_lags(cache);
                    let lag = lags.get(&lag_key).and_then(Value::as_u64).unwrap_or(0) as usize;
                    if lag > 0
                        && let Some(raw) = result.unaligned.take()
                    {
                        result.voice =
                            kino_ml::voice::mix_stems(samples, &raw, lag, amount as f32).0;
                    }
                    lag
                };
                let (voice_raw, voice, background) = (
                    work.join("voice.raw"),
                    work.join("voice.flac"),
                    work.join("background.flac"),
                );
                write_raw(&voice_raw, &result.voice)?;
                let frames = result.voice.len();
                // The background keeps the source's channels: original minus the voice.
                let subtract = if channels == 1 {
                    "mono|c0=c0-c1"
                } else {
                    "stereo|c0=c0-c2|c1=c1-c2"
                };
                let graph = format!(
                    "[1:a]asplit=2[voice][voicecopy];[0:a:0]{},asetpts=N/SR/TB,atrim=end_sample={frames}[original];[original][voicecopy]amerge=inputs=2,pan={subtract}[background]",
                    original_chain(channels)
                );
                let mut args = strings(&["-hide_banner", "-nostdin", "-v", "error", "-i"]);
                args.push(file.display().to_string());
                args.extend(strings(&["-f", "f32le", "-ar", "48000", "-ac", "1", "-i"]));
                args.push(voice_raw.display().to_string());
                args.extend(["-filter_complex".into(), graph]);
                for (label, path) in [("[voice]", &voice), ("[background]", &background)] {
                    args.extend(strings(&[
                        "-map",
                        label,
                        "-c:a",
                        "flac",
                        "-sample_fmt",
                        "s32",
                    ]));
                    args.push(path.display().to_string());
                }
                run(&tools.ffmpeg_path, &args)?;
                let _ = std::fs::remove_file(&voice_raw);
                let details = (candidate == VoiceIsolationEngine::Apple)
                    .then_some(ran)
                    .flatten();
                let stem = stem_record(
                    name,
                    details,
                    amount,
                    frames,
                    file,
                    source_sha256,
                    channels,
                    (lag, measured, result.lag_strength),
                );
                let kept = crate::voice_cache::finish(work, &folder, &stem)?;
                return Ok(Stems {
                    engine: name,
                    note: note(),
                    voice: kept.voice,
                    background: kept.background,
                    folder,
                    cached: false,
                });
            }
            Err(error) => {
                let said = ml_message(&error);
                if engine != "auto" {
                    return Err(refusal(engine, said, "failed", engines));
                }
                skipped.push(format!("{name}: {}.", said.trim_end_matches('.')));
                last = Some(said);
            }
        }
    }
    Err(last.unwrap_or_else(|| {
        format!(
            "No voice isolation engine is available. {}",
            skipped.join(" ")
        )
    }))
}

/// One stem as a library file of kind `form` (m4a, mp4 or webm), in `work` (`media.mjs output`).
fn stem_file(
    tools: &FfmpegPipeConfig,
    file: &Path,
    stem: &Path,
    form: &str,
    lead: f64,
    work: &Path,
) -> Result<PathBuf, String> {
    let target = work.join(format!(
        "{}.{form}",
        stem.file_stem().unwrap_or_default().to_string_lossy()
    ));
    let mut args = strings(&["-hide_banner", "-nostdin", "-v", "error"]);
    if form == "m4a" {
        args.extend(["-i".into(), stem.display().to_string()]);
        args.extend(strings(&["-map", "0:a:0"]));
    } else {
        // The picture is copied as it is; only the sound is new.
        args.extend(["-i".into(), file.display().to_string()]);
        args.extend(["-i".into(), stem.display().to_string()]);
        args.extend(strings(&[
            "-map",
            "0:V:0",
            "-map",
            "1:a:0",
            "-c:v",
            "copy",
            "-map_metadata",
            "0",
        ]));
    }
    if lead > 0.0 {
        let samples = (lead * VOICE_SAMPLE_RATE as f64 + 0.5).floor();
        args.extend(["-af".into(), format!("adelay=delays={samples}S:all=1")]);
    }
    if form == "webm" {
        args.extend(strings(&["-c:a", "libopus", "-b:a", "192k", "-f", "webm"]));
    } else {
        args.extend(strings(&[
            "-c:a",
            "flac",
            "-sample_fmt",
            "s32",
            "-movflags",
            "+faststart",
            "-f",
            "mp4",
        ]));
    }
    args.push(target.display().to_string());
    run(&tools.ffmpeg_path, &args)?;
    Ok(target)
}

/// "Interview.mp4" to "Interview" (`media.mjs mediaBaseName`).
fn media_base_name(name: &str) -> String {
    let text = if name.trim().is_empty() {
        "sound"
    } else {
        name.trim()
    };
    match text.rfind('.') {
        Some(dot) if dot > 0 && text.len() - dot <= 5 => text[..dot].to_string(),
        _ => text.to_string(),
    }
}

/// The background layer's name: the layer's name without a media file ending, plus -background
/// (`translate-checks.mjs`).
pub fn background_name(layer_name: &str) -> String {
    let lower = layer_name.to_lowercase();
    let base = [
        ".mp4", ".webm", ".mov", ".m4a", ".mp3", ".wav", ".ogg", ".aac", ".flac",
    ]
    .iter()
    .find(|ext| lower.ends_with(*ext))
    .map_or(layer_name, |ext| {
        &layer_name[..layer_name.len() - ext.len()]
    });
    format!("{base}-background")
}

/// An animation that changes only the volume (a fade, a duck dip): the background gets a copy.
fn volume_only(animation: &Value) -> bool {
    let kind = animation.get("kind").and_then(Value::as_str).unwrap_or("");
    ["in", "out", "custom"].contains(&kind)
        && ["from", "to"].iter().all(|end| {
            animation
                .get(*end)
                .and_then(Value::as_object)
                .is_some_and(|m| !m.is_empty() && m.keys().all(|k| k == "volume"))
        })
}

pub async fn apply(
    svc: &crate::AgentService,
    doc: &Document,
    op: &Value,
) -> Result<Reached, String> {
    let started = Instant::now();
    let scene_id = op.get("sceneId").and_then(Value::as_str).unwrap_or("");
    let layer_id = op
        .get("layerId")
        .and_then(Value::as_str)
        .ok_or("isolate_voice needs layer: the audio or video layer whose sound to split.")?;
    let keep: &'static str = match op.get("keep") {
        None | Some(Value::Null) => "voice",
        Some(v) => v
            .as_str()
            .and_then(|k| KEEPS.iter().find(|known| **known == k).copied())
            .ok_or_else(|| {
                format!("keep must be \"voice\", \"background\" or \"both\", not {v}.")
            })?,
    };
    let engine: &'static str = match op.get("engine") {
        None | Some(Value::Null) => "auto",
        Some(v) => v
            .as_str()
            .and_then(|e| ENGINES.iter().find(|known| **known == e).copied())
            .ok_or_else(|| {
                format!("engine must be \"auto\", \"dpdfnet\", \"apple\", \"rnnoise\", not {v}.")
            })?,
    };
    let amount = match op.get("amount") {
        None | Some(Value::Null) => 1.0,
        Some(v) => v
            .as_f64()
            .filter(|a| (0.0..=1.0).contains(a))
            .ok_or_else(|| {
                format!("amount must be a number from 0 to 1 (1 keeps only the voice), not {v}.")
            })?,
    };
    let scene = doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or_else(|| format!("No layer \"{layer_id}\" in this scene."))?;
    let layer = scene
        .layers
        .iter()
        .find(|l| l.id == layer_id)
        .ok_or_else(|| format!("No layer \"{layer_id}\" in this scene."))?;
    if !matches!(layer.layer_type, LayerType::Audio | LayerType::Video) {
        let kind = serde_json::to_value(layer.layer_type)
            .ok()
            .and_then(|v| v.as_str().map(str::to_string))
            .unwrap_or_default();
        return Err(format!(
            "isolate_voice splits the sound of an audio or video layer, and \"{}\" is a {kind} layer.",
            layer.name
        ));
    }
    let missing = "the layer's sound is not in kino's media library; import the file with project {action:\"import\", file} and use its src.";
    let parsed = parse_media_source(&layer.src).ok_or(missing)?;
    let file = svc.media().media_path(&parsed.id);
    if !file.is_file() {
        return Err(missing.into());
    }
    let record = svc.media().read_record(&parsed.id).ok().flatten();
    let mime = record
        .as_ref()
        .and_then(|r| r.mime.clone())
        .unwrap_or_else(|| match layer.layer_type {
            LayerType::Video if parsed.id.ends_with(".webm") => "video/webm".into(),
            LayerType::Video => "video/mp4".into(),
            _ => "audio/mp4".into(),
        });
    let name = record
        .as_ref()
        .and_then(|r| r.name.clone())
        .unwrap_or_else(|| layer.name.clone());
    if layer.layer_type == LayerType::Video && !["video/mp4", "video/webm"].contains(&mime.as_str())
    {
        return Err(format!(
            "isolate_voice keeps a video's picture in an MP4 or WebM file, and \"{}\" is {mime}.",
            layer.name
        ));
    }

    // The heavy part (decode, engine, FFmpeg) runs off the async threads, one job at a time.
    let tools = FfmpegPipeConfig::default();
    let data_dir = svc.config().data_dir.clone();
    let cache = data_dir.join("voice");
    let work = cache.join(format!(".media-{}", uuid::Uuid::new_v4().simple()));
    let library = svc.media().clone();
    let own = match mime.as_str() {
        "video/mp4" => "mp4",
        "video/webm" => "webm",
        _ => "m4a",
    };
    let wanted: Vec<(&'static str, &'static str)> = match keep {
        "both" => vec![("voice", own), ("background", "m4a")],
        "background" => vec![("background", own)],
        _ => vec![("voice", own)],
    };
    let layer_name = layer.name.clone();
    let range = media_playback_range(layer, scene.duration);
    let ends = range.map(|r| {
        let end = if r.remapped {
            media_sound_time(layer, r.end)
        } else {
            r.offset + r.duration
        };
        (r.offset.min(end), r.offset.max(end))
    });
    let runtime = tokio::runtime::Handle::current();
    let job_work = work.clone();
    let job_file = file.clone();
    let made = tokio::task::spawn_blocking(move || {
        let work = job_work;
        let Some((channels, lead)) = probe_sound(&tools, &job_file)? else {
            return Err(format!(
                "\"{layer_name}\" has no sound to split. Pick an audio or video layer whose file has sound."
            ));
        };
        let stems = make_stems(
            &data_dir, &tools, &job_file, channels, engine, amount, &cache, runtime,
        )?;
        if !stems.cached {
            crate::voice_cache::prune(
                &cache,
                &stems.folder,
                crate::voice_cache::STEM_CACHE_ENTRIES,
                crate::voice_cache::STEM_CACHE_BYTES,
            );
        }
        // The library file made from a stem in this form before is used while it is still in
        // the library (media.json, `media.mjs output`).
        let slots = crate::voice_cache::media_slots(&stems.folder);
        let mut outputs = Vec::new();
        for (stem, form) in &wanted {
            let reused = slots
                .get(&format!("{stem}.{form}"))
                .and_then(Value::as_str)
                .filter(|id| library.media_path(id).is_file())
                .and_then(|id| {
                    library
                        .read_record(id)
                        .ok()
                        .flatten()
                        .filter(|r| r.id == id)
                });
            if let Some(record) = reused {
                outputs.push((*stem, *form, Output::Reused(Box::new(record))));
                continue;
            }
            let path = if *stem == "voice" {
                &stems.voice
            } else {
                &stems.background
            };
            std::fs::create_dir_all(&work)
                .map_err(|e| format!("A work folder could not be made: {e}"))?;
            let made = stem_file(&tools, &job_file, path, form, lead, &work)?;
            outputs.push((*stem, *form, Output::Made(made)));
        }
        let measured = ends.map_or_else(
            || stem_levels_line(&[], &[], LEVEL_RATE as f64, 0.0, 0.0),
            |(from, to)| {
                let original = decode(&tools, &job_file, LEVEL_RATE, Some(&mono_mix(channels)));
                let voice = decode(&tools, &stems.voice, LEVEL_RATE, None);
                match (original, voice) {
                    (Ok(o), Ok(v)) => stem_levels_line(&o, &v, LEVEL_RATE as f64, from, to),
                    _ => stem_levels_line(&[], &[], LEVEL_RATE as f64, 0.0, 0.0),
                }
            },
        );
        Ok((
            stems.engine,
            stems.note,
            outputs,
            measured,
            (stems.folder, stems.cached),
        ))
    })
    .await
    .map_err(|e| format!("isolate_voice stopped: {e}"));
    let made = match made {
        Ok(Ok(made)) => made,
        Ok(Err(e)) | Err(e) => {
            let _ = std::fs::remove_dir_all(&work);
            return Err(e);
        }
    };
    let (engine_used, engine_note, outputs, measured, (folder, stems_cached)) = made;
    let base = media_base_name(&name);
    let mut records = Vec::new();
    let mut made_any = false;
    for (stem, form, output) in outputs {
        let path = match output {
            Output::Reused(record) => {
                records.push((stem, *record));
                continue;
            }
            Output::Made(path) => path,
        };
        made_any = true;
        let label = format!("{base} ({stem}).{form}");
        let imported = Box::pin(crate::media_import::import_for_project(
            svc,
            &path,
            Some(&label),
            Some(doc.id.clone()),
        ))
        .await;
        match imported {
            Ok(imported) => {
                crate::voice_cache::remember_media(
                    &folder,
                    &format!("{stem}.{form}"),
                    &imported.record.id,
                );
                records.push((stem, imported.record));
            }
            Err(e) => {
                let _ = std::fs::remove_dir_all(&work);
                return Err(format!(
                    "The {stem} file could not be added to the library: {e}"
                ));
            }
        }
    }
    let _ = std::fs::remove_dir_all(&work);
    let made = Made {
        engine: engine_used,
        note: engine_note,
        measured,
        keep,
        records,
        started,
        cached: stems_cached && !made_any,
    };
    // The document work (replace_media, the background layer) runs on its own thread: reading a
    // layer back from JSON takes a deep stack in debug builds, and the edit call is already deep.
    // These ops place no text, so they need no fonts.
    let (doc, op) = (doc.clone(), op.clone());
    let (scene_id, layer_id) = (scene_id.to_string(), layer_id.to_string());
    tokio::task::spawn_blocking(move || point_at_stems(&doc, &op, &scene_id, &layer_id, made))
        .await
        .map_err(|e| format!("isolate_voice stopped: {e}"))?
}

/// What the engine and the library made for one isolate_voice.
struct Made {
    engine: &'static str,
    note: Option<String>,
    measured: String,
    keep: &'static str,
    records: Vec<(&'static str, kino_store::MediaRecord)>,
    started: Instant,
    /// The stems and every library file were already made (`media.mjs make` cached).
    cached: bool,
}

/// A library file for one stem: one made before and still there, or a new file to import.
enum Output {
    Reused(Box<kino_store::MediaRecord>),
    Made(PathBuf),
}

/// Points the layer at the kept stem, adds the background layer for keep "both", and writes the
/// receipt.
fn point_at_stems(
    doc: &Document,
    op: &Value,
    scene_id: &str,
    layer_id: &str,
    made: Made,
) -> Result<Reached, String> {
    let Made {
        engine: engine_used,
        note: engine_note,
        measured,
        keep,
        records,
        started,
        cached,
    } = made;
    let scene = doc
        .scenes
        .iter()
        .find(|s| s.id == scene_id)
        .ok_or("The scene is gone.")?;
    let layer = scene
        .layers
        .iter()
        .find(|l| l.id == layer_id)
        .ok_or("The layer is gone.")?;
    let upload = |record: &kino_store::MediaRecord| UploadedMediaRecord {
        id: record.id.clone(),
        src: record
            .src
            .clone()
            .unwrap_or_else(|| format!("/api/media/{}", record.id)),
        mime: record.mime.clone().unwrap_or_default(),
        name: record.name.clone(),
        duration: record.extra.get("duration").and_then(Value::as_f64),
        animated: None,
        frame_count: None,
        measurement_succeeded: None,
        log: None,
    };
    let kept_stem = if keep == "background" {
        "background"
    } else {
        "voice"
    };
    let kept = records
        .iter()
        .find(|(stem, _)| *stem == kept_stem)
        .map(|(_, r)| upload(r))
        .ok_or("isolate_voice made no file to keep.")?;
    let mut ctx = OperationContext::default();
    ctx.media_by_id.insert(kept.id.clone(), kept.clone());
    let replace = json!({ "type": "replace_media", "sceneId": scene_id, "layerId": layer_id, "mediaId": kept.id });
    let mut next = apply_operations(doc, &[replace], &ctx)
        .map_err(|e| e.to_string())?
        .document;
    // The new files keep the original's timing, so they keep its sync links.
    kino_audio_plan::alias_clip_links(&mut next, &layer.src, &kept.src);
    // A video stem has the same picture, so the subject marked on the old file is this file's.
    if let Some(kept_layer) = next
        .scenes
        .iter_mut()
        .find(|s| s.id == scene_id)
        .and_then(|s| s.layers.iter_mut().find(|l| l.id == layer_id))
        && kept_layer.layer_type == LayerType::Video
        && let Some(boxes) = kept_layer.extra.get_mut("subjectBoxes")
        && boxes.get("src").and_then(Value::as_str) == Some(layer.src.as_str())
    {
        boxes["src"] = json!(kept.src);
    }
    let mut notes: Vec<String> = engine_note.into_iter().collect();
    if keep == "both" {
        let background = records
            .iter()
            .find(|(stem, _)| *stem == "background")
            .map(|(_, r)| upload(r))
            .ok_or("isolate_voice made no background file.")?;
        kino_audio_plan::alias_clip_links(&mut next, &layer.src, &background.src);
        let background_id = op
            .get("backgroundId")
            .and_then(Value::as_str)
            .map_or_else(|| uuid::Uuid::new_v4().to_string(), str::to_string);
        let background_label = op
            .get("backgroundName")
            .and_then(Value::as_str)
            .map_or_else(|| background_name(&layer.name), str::to_string);
        let animations: Vec<Value> = layer
            .animations
            .iter()
            .filter_map(|a| serde_json::to_value(a).ok())
            .filter(volume_only)
            .map(|mut a| {
                a["id"] = json!(uuid::Uuid::new_v4().to_string());
                a
            })
            .collect();
        let mut properties = json!({
            "id": background_id, "name": background_label, "src": background.src,
            "mediaSourceDuration": background.duration.unwrap_or(0.0),
            "mediaStart": layer.media_start, "mediaDuration": layer.media_duration,
            "mediaOffset": layer.media_offset, "volume": layer.volume,
            "animations": animations,
        });
        if !layer.playback_windows.is_empty() {
            properties["playbackWindows"] = json!(layer.playback_windows);
        }
        let add = json!({ "type": "add_layer", "sceneId": scene_id, "layerType": "audio", "properties": properties });
        next = apply_operations(&next, &[add], &ctx)
            .map_err(|e| e.to_string())?
            .document;
        // Right above the layer, in its group; a group that refuses it leaves it at the top.
        let moved = json!({ "type": "move_layers", "sceneId": scene_id, "layerIds": [background_id], "position": "above", "referenceId": layer_id });
        match apply_operations(&next, &[moved], &ctx) {
            Ok(done) => next = done.document,
            Err(e) => notes.push(format!(
                "{background_label} is at the top of the scene, not beside {} ({e})",
                layer.name
            )),
        }
        // An audio layer has no Hide and Show, so it plays where a hidden video would be silent.
        if layer.layer_type == LayerType::Video
            && let Some(range) = media_playback_range(layer, scene.duration)
            && !kino_audio_plan::hidden_spans(&scene.layers, layer, range.start, range.end)
                .is_empty()
        {
            notes.push(format!(
                "{} is hidden for part of its Play range; {background_label} plays through it (audio layers have no Hide/Show)",
                layer.name
            ));
        }
    }
    let seconds = round1(started.elapsed().as_secs_f64());
    let mut voice = json!({ "engine": engine_used, "seconds": seconds, "cached": cached, "keep": keep, "measured": measured });
    if !notes.is_empty() {
        voice["note"] = json!(notes.join("; "));
    }
    Ok(Reached {
        document: next,
        notes: vec![format!("voice: {voice}")],
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn levels_split_words_and_gaps_as_the_original_does() {
        // 1 s of a loud voice, then 1 s of quiet music: the stem keeps the voice only.
        let rate = 1000.0;
        let original: Vec<f32> = (0..2000)
            .map(|i| if i < 1000 { 0.5 } else { 0.05 })
            .collect();
        let voice: Vec<f32> = (0..2000)
            .map(|i| if i < 1000 { 0.5 } else { 0.0 })
            .collect();
        assert_eq!(
            stem_levels_line(&original, &voice, rate, 0.0, 2.0),
            "file 0-2 s: clip sound in the gaps -26 dBFS before, -120 after (94 dB down, on 1 s of gaps); voice in the words -6 dBFS before, -6 after (0 dB, on 1 s of words)"
        );
        assert_eq!(
            stem_levels_line(&[], &[], rate, 0.0, 1.0),
            "levels not measured (no sound in the stretch the layer plays)"
        );
        assert_eq!(background_name("Talk.MP4"), "Talk-background");
        assert_eq!(media_base_name("Interview.mp4"), "Interview");
    }

    #[test]
    fn the_stem_cache_keys_keeps_and_drops_folders_as_the_original() {
        use crate::voice_cache::*;
        // The original's key: sha256 of JSON.stringify({format, source, engine, engineId,
        // amount}), first 32 hex (values from node's crypto on the same text).
        let sha = "ab".repeat(32);
        assert_eq!(
            stem_key(&sha, "rnnoise", "nnnoiseless@0.5.2", 0.75),
            "727a6c861d9169ea6be29f8ca9ca3cd0"
        );
        assert_eq!(
            stem_key(&sha, "apple", "kino-voice high-quality darwin 25", 1.0),
            "23bca78a18709add7ef35c6bf984276b"
        );
        let cache = std::env::temp_dir().join(format!("kino-stems-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(&cache).expect("cache");
        // A work folder is found only once stem.json is in and it is renamed into place.
        let make = |key: &str, bytes: usize| {
            let work = cache.join(format!(".work-{key}"));
            std::fs::create_dir_all(&work).expect("work");
            std::fs::write(work.join("voice.flac"), vec![0u8; bytes]).expect("voice");
            std::fs::write(work.join("background.flac"), vec![0u8; bytes]).expect("bg");
            assert!(cached(&work).is_none());
            finish(&work, &cache.join(key), &json!({ "format": 1 })).expect("kept");
            assert!(!work.exists() && cached(&cache.join(key)).is_some());
        };
        make("a", 10);
        make("b", 10);
        remember_media(&cache.join("a"), "voice.mp4", "id-1.mp4");
        remember_media(&cache.join("a"), "background.m4a", "id-2.m4a");
        assert_eq!(media_slots(&cache.join("a"))["voice.mp4"], "id-1.mp4");
        assert_eq!(media_slots(&cache.join("a")).len(), 2);
        // Lags are remembered per engine and variant.
        remember_lag(&cache, "rnnoise nnnoiseless@0.5.2", 3);
        assert_eq!(remembered_lags(&cache)["rnnoise nnnoiseless@0.5.2"], 3);
        // The least recently used folder goes first: "a" is used again, so "b" goes.
        std::thread::sleep(std::time::Duration::from_millis(20));
        assert!(cached(&cache.join("a")).is_some());
        make("c", 10);
        prune(&cache, &cache.join("c"), 2, u64::MAX);
        assert!(cache.join("a").is_dir() && !cache.join("b").exists());
        // The byte limit drops the rest but never the folder just made; a fresh work folder stays.
        std::fs::create_dir_all(cache.join(".work-busy")).expect("busy");
        prune(&cache, &cache.join("c"), 10, 30);
        assert!(!cache.join("a").exists() && cache.join("c").is_dir());
        assert!(cache.join(".work-busy").is_dir());
        let _ = std::fs::remove_dir_all(&cache);
    }
}
