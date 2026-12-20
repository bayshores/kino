//! Optional local 4-stem audio separation (`vocals`, `drums`, `bass`, `other`) loaded from
//! `<data_dir>/models/stems/` with a deterministic pure-Rust spectral/harmonic-percussive +
//! Mid-Side vocal + Linkwitz-Riley sub-bass fallback and bounded `<data_dir>/cache/stems/<key>/`
//! 48 kHz WAV caching.
//!
//! 100% local only: never makes network or cloud calls. Never plays audio out loud.

use std::f64::consts::PI;
use std::fs;
use std::path::{Path, PathBuf};

use ort::session::Session;
use ort::value::TensorRef;
use serde::{Deserialize, Serialize};

use crate::MlError;
use crate::embeddings::resample_linear;
use crate::onnx::{OnnxRuntimeManager, OnnxSessionConfig};

/// Canonical stem WAV sample rate (48 kHz stereo).
pub const STEM_SAMPLE_RATE: u32 = 48_000;

/// STFT parameters for pure-Rust HPSS + Mid-Side spectral separation (at 48 kHz).
const STFT_N_FFT: usize = 2048;
const STFT_HOP: usize = 512;
/// Harmonic median filter kernel length along time (~224 ms at 48 kHz / 512 hop).
const HPSS_TIME_KERNEL: usize = 21;
/// Percussive median filter kernel length along frequency (~400 Hz at 23.4 Hz/bin).
const HPSS_FREQ_KERNEL: usize = 17;
/// Linkwitz-Riley 4th-order bass crossover frequency in Hz.
const LR4_BASS_CROSSOVER_HZ: f64 = 220.0;

/// Preferred ONNX filenames searched inside `<data_dir>/models/stems/`.
const PREFERRED_STEM_MODELS: &[&str] = &[
    "htdemucs.onnx",
    "htdemucs_ft.onnx",
    "demucs_v4.onnx",
    "demucs.onnx",
    "stems_4.onnx",
    "stems.onnx",
];

/// Planar stereo PCM stem buffer at `sample_rate` (samples in `[-1.0, 1.0]`).
#[derive(Debug, Clone, PartialEq)]
pub struct StereoStem {
    pub left: Vec<f32>,
    pub right: Vec<f32>,
    pub sample_rate: u32,
}

impl StereoStem {
    /// Creates a new planar stereo stem, truncating both channels to the shared length.
    pub fn new(mut left: Vec<f32>, mut right: Vec<f32>, sample_rate: u32) -> Self {
        let len = left.len().min(right.len());
        left.truncate(len);
        right.truncate(len);
        Self {
            left,
            right,
            sample_rate: sample_rate.max(1),
        }
    }

    /// Number of stereo sample frames.
    #[inline]
    pub fn frames(&self) -> usize {
        self.left.len().min(self.right.len())
    }

    /// RMS level across both channels.
    pub fn rms(&self) -> f64 {
        let len = self.frames();
        if len == 0 {
            return 0.0;
        }
        let mut sum_sq = 0.0_f64;
        for i in 0..len {
            let l = self.left[i] as f64;
            let r = self.right[i] as f64;
            sum_sq += 0.5 * (l * l + r * r);
        }
        (sum_sq / len as f64).sqrt()
    }
}

/// Complete 4-stem split (`vocals`, `drums`, `bass`, `other`) at 48 kHz stereo.
#[derive(Debug, Clone, PartialEq)]
pub struct SeparatedStems {
    pub vocals: StereoStem,
    pub drums: StereoStem,
    pub bass: StereoStem,
    pub other: StereoStem,
    pub sample_rate: u32,
}

/// On-disk WAV paths for one cached track under `<data_dir>/cache/stems/<key>/`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StemCachePaths {
    pub vocals: PathBuf,
    pub drums: PathBuf,
    pub bass: PathBuf,
    pub other: PathBuf,
}

impl StemCachePaths {
    /// Returns true if all four WAV files exist on disk.
    pub fn all_exist(&self) -> bool {
        self.vocals.is_file() && self.drums.is_file() && self.bass.is_file() && self.other.is_file()
    }
}

/// Which local engine produced a [`SeparatedStems`] result.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum StemBackend {
    /// Local ONNX / CoreML 4-stem model loaded from `<data_dir>/models/stems/`.
    OnnxCoreMl,
    /// Deterministic pure-Rust HPSS + Mid-Side + Linkwitz-Riley 4-stem splitter.
    PureRustFallback,
    /// Loaded from `<data_dir>/cache/stems/<key>/{vocals,drums,bass,other}.wav`.
    DiskCache,
}

/// Separation output along with backend provenance and optional cached WAV paths.
#[derive(Debug, Clone, PartialEq)]
pub struct StemSeparationResult {
    pub stems: SeparatedStems,
    pub backend: StemBackend,
    pub paths: Option<StemCachePaths>,
    pub note: Option<String>,
}

/// Returns the model directory `<data_dir>/models/stems`.
pub fn stems_models_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("models").join("stems")
}

/// Returns the cache directory `<data_dir>/cache/stems` (paired with `CachePruner::prune_stems`).
pub fn stems_cache_dir(data_dir: &Path) -> PathBuf {
    data_dir.join("cache").join("stems")
}

/// Discovers a local ONNX 4-stem model inside `<data_dir>/models/stems/`, if present.
pub fn discover_stems_model(data_dir: &Path) -> Option<PathBuf> {
    let dir = stems_models_dir(data_dir);
    if !dir.is_dir() {
        return None;
    }
    for name in PREFERRED_STEM_MODELS {
        let candidate = dir.join(name);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    let mut onnx_files: Vec<PathBuf> = fs::read_dir(&dir)
        .ok()?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| {
            path.is_file()
                && path
                    .extension()
                    .and_then(|ext| ext.to_str())
                    .is_some_and(|ext| ext.eq_ignore_ascii_case("onnx"))
        })
        .collect();
    onnx_files.sort();
    onnx_files.into_iter().next()
}

fn sanitize_cache_key(key: &str) -> Result<String, MlError> {
    let trimmed = key.trim();
    if trimmed.is_empty() {
        return Err(MlError::InvalidInput(
            "stem cache key must not be empty".to_string(),
        ));
    }
    let clean: String = trimmed
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect();
    if clean.is_empty() || clean.len() > 160 {
        return Err(MlError::InvalidInput(
            "stem cache key length must be between 1 and 160 characters".to_string(),
        ));
    }
    Ok(clean)
}

/// Resolves `<data_dir>/cache/stems/<key>/{vocals,drums,bass,other}.wav`.
pub fn stem_cache_paths(data_dir: &Path, key: &str) -> Result<StemCachePaths, MlError> {
    let clean = sanitize_cache_key(key)?;
    let dir = stems_cache_dir(data_dir).join(clean);
    Ok(StemCachePaths {
        vocals: dir.join("vocals.wav"),
        drums: dir.join("drums.wav"),
        bass: dir.join("bass.wav"),
        other: dir.join("other.wav"),
    })
}

/// Writes a 48 kHz stereo 16-bit PCM WAV atomically via a `.tmp` staging file.
pub fn write_stereo_wav_pcm16(path: &Path, stem: &StereoStem) -> Result<(), MlError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let frames = stem.frames();
    let channels: u16 = 2;
    let bits_per_sample: u16 = 16;
    let block_align: u16 = channels * (bits_per_sample / 8);
    let sample_rate = stem.sample_rate.max(1);
    let byte_rate: u32 = sample_rate.saturating_mul(block_align as u32);
    let data_bytes_usize = frames.saturating_mul(block_align as usize);
    let data_bytes = u32::try_from(data_bytes_usize)
        .map_err(|_| MlError::InvalidInput("stem WAV exceeds 4 GiB RIFF limit".to_string()))?;
    let riff_size = 36u32
        .checked_add(data_bytes)
        .ok_or_else(|| MlError::InvalidInput("stem WAV exceeds RIFF size limit".to_string()))?;

    let mut bytes = Vec::with_capacity(44 + data_bytes_usize);
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&riff_size.to_le_bytes());
    bytes.extend_from_slice(b"WAVE");
    bytes.extend_from_slice(b"fmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes()); // WAVE_FORMAT_PCM
    bytes.extend_from_slice(&channels.to_le_bytes());
    bytes.extend_from_slice(&sample_rate.to_le_bytes());
    bytes.extend_from_slice(&byte_rate.to_le_bytes());
    bytes.extend_from_slice(&block_align.to_le_bytes());
    bytes.extend_from_slice(&bits_per_sample.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&data_bytes.to_le_bytes());

    for i in 0..frames {
        let l = (stem.left[i].clamp(-1.0, 1.0) * 32_767.0).round() as i16;
        let r = (stem.right[i].clamp(-1.0, 1.0) * 32_767.0).round() as i16;
        bytes.extend_from_slice(&l.to_le_bytes());
        bytes.extend_from_slice(&r.to_le_bytes());
    }

    let tmp_path = path.with_extension("wav.tmp");
    fs::write(&tmp_path, &bytes)?;
    fs::rename(&tmp_path, path)?;
    Ok(())
}

/// Reads a stereo (or mono, duplicated to stereo) 16-bit PCM or 32-bit float WAV file.
pub fn read_stereo_wav(path: &Path) -> Result<StereoStem, MlError> {
    let bytes = fs::read(path)?;
    if bytes.len() < 44 || &bytes[0..4] != b"RIFF" || &bytes[8..12] != b"WAVE" {
        return Err(MlError::InvalidInput(format!(
            "invalid WAV header in {}",
            path.display()
        )));
    }

    let mut pos = 12usize;
    let mut format_tag = 0u16;
    let mut channels = 0u16;
    let mut sample_rate = 0u32;
    let mut bits_per_sample = 0u16;
    let mut data_slice: Option<&[u8]> = None;

    while pos + 8 <= bytes.len() {
        let chunk_id = &bytes[pos..pos + 4];
        let chunk_len = u32::from_le_bytes([
            bytes[pos + 4],
            bytes[pos + 5],
            bytes[pos + 6],
            bytes[pos + 7],
        ]) as usize;
        let payload_start = pos + 8;
        let payload_end = payload_start.saturating_add(chunk_len).min(bytes.len());
        let payload = &bytes[payload_start..payload_end];

        if chunk_id == b"fmt " && payload.len() >= 16 {
            format_tag = u16::from_le_bytes([payload[0], payload[1]]);
            channels = u16::from_le_bytes([payload[2], payload[3]]);
            sample_rate = u32::from_le_bytes([payload[4], payload[5], payload[6], payload[7]]);
            bits_per_sample = u16::from_le_bytes([payload[14], payload[15]]);
        } else if chunk_id == b"data" {
            data_slice = Some(payload);
            break;
        }

        // RIFF chunks are padded to even byte boundaries.
        pos = payload_start.saturating_add(chunk_len + (chunk_len & 1));
    }

    let data = data_slice.ok_or_else(|| {
        MlError::InvalidInput(format!("WAV file {} missing data chunk", path.display()))
    })?;
    if channels == 0 || sample_rate == 0 {
        return Err(MlError::InvalidInput(format!(
            "WAV file {} missing fmt chunk",
            path.display()
        )));
    }

    let bytes_per_sample = (bits_per_sample / 8) as usize;
    let frame_bytes = bytes_per_sample.saturating_mul(channels as usize);
    if frame_bytes == 0 {
        return Err(MlError::InvalidInput(
            "invalid WAV sample format".to_string(),
        ));
    }
    let frames = data.len() / frame_bytes;
    let mut left = Vec::with_capacity(frames);
    let mut right = Vec::with_capacity(frames);

    match (format_tag, bits_per_sample) {
        (1, 16) => {
            for f in 0..frames {
                let base = f * frame_bytes;
                let l = i16::from_le_bytes([data[base], data[base + 1]]) as f32 / 32_768.0;
                let r = if channels >= 2 {
                    i16::from_le_bytes([data[base + 2], data[base + 3]]) as f32 / 32_768.0
                } else {
                    l
                };
                left.push(l);
                right.push(r);
            }
        }
        (3, 32) => {
            for f in 0..frames {
                let base = f * frame_bytes;
                let l = f32::from_le_bytes([
                    data[base],
                    data[base + 1],
                    data[base + 2],
                    data[base + 3],
                ]);
                let r = if channels >= 2 {
                    f32::from_le_bytes([
                        data[base + 4],
                        data[base + 5],
                        data[base + 6],
                        data[base + 7],
                    ])
                } else {
                    l
                };
                left.push(l);
                right.push(r);
            }
        }
        _ => {
            return Err(MlError::InvalidInput(format!(
                "unsupported WAV format tag {format_tag} ({bits_per_sample}-bit)"
            )));
        }
    }

    Ok(StereoStem::new(left, right, sample_rate))
}

/// Saves all four stems as 48 kHz WAV files under `<data_dir>/cache/stems/<key>/`.
pub fn save_stems_cache(
    data_dir: &Path,
    key: &str,
    stems: &SeparatedStems,
) -> Result<StemCachePaths, MlError> {
    let paths = stem_cache_paths(data_dir, key)?;
    write_stereo_wav_pcm16(&paths.vocals, &stems.vocals)?;
    write_stereo_wav_pcm16(&paths.drums, &stems.drums)?;
    write_stereo_wav_pcm16(&paths.bass, &stems.bass)?;
    write_stereo_wav_pcm16(&paths.other, &stems.other)?;
    Ok(paths)
}

/// Loads all four cached stem WAVs from `<data_dir>/cache/stems/<key>/` if every stem is present.
pub fn load_stems_cache(
    data_dir: &Path,
    key: &str,
) -> Result<Option<(SeparatedStems, StemCachePaths)>, MlError> {
    let paths = stem_cache_paths(data_dir, key)?;
    if !paths.all_exist() {
        return Ok(None);
    }
    let vocals = read_stereo_wav(&paths.vocals)?;
    let drums = read_stereo_wav(&paths.drums)?;
    let bass = read_stereo_wav(&paths.bass)?;
    let other = read_stereo_wav(&paths.other)?;
    let sr = vocals.sample_rate;
    Ok(Some((
        SeparatedStems {
            vocals,
            drums,
            bass,
            other,
            sample_rate: sr,
        },
        paths,
    )))
}

/// Local 4-stem audio separator that loads an optional ONNX/CoreML model from
/// `<data_dir>/models/stems/` and falls back deterministically to the pure-Rust spectral/HPSS +
/// Mid-Side + Linkwitz-Riley 4-stem splitter.
#[derive(Debug)]
pub struct StemSeparator {
    onnx: OnnxRuntimeManager,
    config: OnnxSessionConfig,
    model_path: Option<PathBuf>,
    session: Option<Session>,
}

impl StemSeparator {
    /// Creates a separator pointed at `<data_dir>/models/stems/`.
    pub fn new(data_dir: &Path) -> Self {
        Self {
            onnx: OnnxRuntimeManager::new(),
            config: OnnxSessionConfig::default(),
            model_path: discover_stems_model(data_dir),
            session: None,
        }
    }

    /// Creates a separator with an explicit ONNX manager and optional model path.
    pub fn with_model_path(onnx: OnnxRuntimeManager, model_path: Option<PathBuf>) -> Self {
        Self {
            onnx,
            config: OnnxSessionConfig::default(),
            model_path,
            session: None,
        }
    }

    /// Overrides the ONNX session configuration.
    pub fn with_session_config(mut self, config: OnnxSessionConfig) -> Self {
        self.config = config;
        self
    }

    /// Returns true if a local ONNX 4-stem model file was discovered on disk.
    pub fn has_local_model(&self) -> bool {
        self.model_path.as_ref().is_some_and(|p| p.is_file())
    }

    /// Separates stereo audio into 4 stems (`vocals`, `drums`, `bass`, `other`) at 48 kHz.
    pub fn separate_stereo(
        &mut self,
        left: &[f32],
        right: &[f32],
        sample_rate: u32,
    ) -> Result<StemSeparationResult, MlError> {
        let len = left.len().min(right.len());
        if len == 0 || sample_rate == 0 {
            return Err(MlError::InvalidInput(
                "audio input must be non-empty with sample_rate > 0".to_string(),
            ));
        }

        if let Some(model_path) = self.model_path.clone()
            && model_path.is_file()
        {
            match self.run_onnx_stems(&model_path, &left[..len], &right[..len], sample_rate) {
                Ok(stems) => {
                    return Ok(StemSeparationResult {
                        stems,
                        backend: StemBackend::OnnxCoreMl,
                        paths: None,
                        note: None,
                    });
                }
                Err(err) => {
                    let stems = separate_stems_pure_rust(&left[..len], &right[..len], sample_rate)?;
                    return Ok(StemSeparationResult {
                        stems,
                        backend: StemBackend::PureRustFallback,
                        paths: None,
                        note: Some(format!(
                            "Local stems ONNX inference unavailable ({err}); used pure-Rust fallback."
                        )),
                    });
                }
            }
        }

        let stems = separate_stems_pure_rust(&left[..len], &right[..len], sample_rate)?;
        Ok(StemSeparationResult {
            stems,
            backend: StemBackend::PureRustFallback,
            paths: None,
            note: Some(
                "No local stems model in models/stems; used pure-Rust fallback.".to_string(),
            ),
        })
    }

    /// Loads cached 48 kHz stem WAVs from `<data_dir>/cache/stems/<key>/` when present;
    /// otherwise runs local stem separation and writes `vocals.wav`, `drums.wav`, `bass.wav`,
    /// `other.wav`.
    pub fn separate_or_load(
        &mut self,
        data_dir: &Path,
        key: &str,
        left: &[f32],
        right: &[f32],
        sample_rate: u32,
    ) -> Result<StemSeparationResult, MlError> {
        if let Ok(Some((stems, paths))) = load_stems_cache(data_dir, key) {
            return Ok(StemSeparationResult {
                stems,
                backend: StemBackend::DiskCache,
                paths: Some(paths),
                note: None,
            });
        }
        let mut result = self.separate_stereo(left, right, sample_rate)?;
        let paths = save_stems_cache(data_dir, key, &result.stems)?;
        result.paths = Some(paths);
        Ok(result)
    }

    fn run_onnx_stems(
        &mut self,
        model_path: &Path,
        left: &[f32],
        right: &[f32],
        sample_rate: u32,
    ) -> Result<SeparatedStems, MlError> {
        if self.session.is_none() {
            let session = self.onnx.load_session(model_path, Some(&self.config))?;
            self.session = Some(session);
        }
        let session = self.session.as_mut().expect("stems session loaded");

        let (l48, r48) = to_48khz_stereo(left, right, sample_rate);
        let frames = l48.len();
        let mut input = Vec::with_capacity(2 * frames);
        input.extend_from_slice(&l48);
        input.extend_from_slice(&r48);

        let input_name = session
            .inputs()
            .first()
            .map(|i| i.name().to_string())
            .unwrap_or_else(|| "audio".to_string());

        let tensor = TensorRef::from_array_view(([1usize, 2, frames], input.as_slice()))
            .map_err(|err| MlError::Ml(format!("Failed to create stems input tensor: {err}")))?;
        let outputs = session
            .run(ort::inputs![input_name.as_str() => tensor])
            .map_err(|err| MlError::Ml(format!("Stems ONNX inference failed: {err}")))?;

        let (_, data) = outputs[0]
            .try_extract_tensor::<f32>()
            .map_err(|err| MlError::Ml(format!("Failed to extract stems output tensor: {err}")))?;

        let needed = 4 * 2 * frames;
        if data.len() < needed {
            return Err(MlError::Ml(format!(
                "Stems ONNX output had {} floats, expected at least {needed}",
                data.len()
            )));
        }

        // Standard 4-stem Demucs layout: [drums, bass, other, vocals] x [L, R] x [frames].
        let slice_stem = |idx: usize| -> StereoStem {
            let base = idx * 2 * frames;
            StereoStem::new(
                data[base..base + frames].to_vec(),
                data[base + frames..base + 2 * frames].to_vec(),
                STEM_SAMPLE_RATE,
            )
        };

        Ok(SeparatedStems {
            drums: slice_stem(0),
            bass: slice_stem(1),
            other: slice_stem(2),
            vocals: slice_stem(3),
            sample_rate: STEM_SAMPLE_RATE,
        })
    }
}

fn to_48khz_stereo(left: &[f32], right: &[f32], sample_rate: u32) -> (Vec<f32>, Vec<f32>) {
    if sample_rate == STEM_SAMPLE_RATE {
        (left.to_vec(), right.to_vec())
    } else {
        let l = resample_linear(left, sample_rate, STEM_SAMPLE_RATE);
        let r = resample_linear(right, sample_rate, STEM_SAMPLE_RATE);
        let len = l.len().min(r.len());
        (l[..len].to_vec(), r[..len].to_vec())
    }
}

/// Deterministic pure-Rust 4-stem splitter:
/// 1. Full-band STFT Harmonic-Percussive Source Separation (HPSS) extracts broadband transients
///    into `drums` while keeping sustained tonal sources in the harmonic residual.
/// 2. Zero-phase 4th-order Linkwitz-Riley (24 dB/oct, 220 Hz) crossover isolates `bass` from the
///    harmonic residual with zero phase smear.
/// 3. Mid-Side phantom-center coherence + vocal-band spectral weighting extracts centered `vocals`
///    from the upper harmonic band, leaving wide stereo pads and instruments cleanly in `other`.
///
/// Exact energy conservation: `vocals + drums + bass + other == input` (at 48 kHz).
pub fn separate_stems_pure_rust(
    left: &[f32],
    right: &[f32],
    sample_rate: u32,
) -> Result<SeparatedStems, MlError> {
    let len = left.len().min(right.len());
    if len == 0 || sample_rate == 0 {
        return Err(MlError::InvalidInput(
            "audio input must be non-empty with sample_rate > 0".to_string(),
        ));
    }

    let (l48, r48) = to_48khz_stereo(&left[..len], &right[..len], sample_rate);
    let n = l48.len();

    // Stage 1: STFT Harmonic-Percussive Source Separation (drums vs harmonic).
    let (drums_l, drums_r) = extract_percussive_stft(&l48, &r48);
    let mut harm_l = vec![0.0_f32; n];
    let mut harm_r = vec![0.0_f32; n];
    for i in 0..n {
        harm_l[i] = l48[i] - drums_l[i];
        harm_r[i] = r48[i] - drums_r[i];
    }

    // Stage 2: Zero-phase Linkwitz-Riley 4th-order (24 dB/oct) sub-bass/bass split at 220 Hz.
    let bass_l = zero_phase_lr4_lowpass(&harm_l, STEM_SAMPLE_RATE as f64, LR4_BASS_CROSSOVER_HZ);
    let bass_r = zero_phase_lr4_lowpass(&harm_r, STEM_SAMPLE_RATE as f64, LR4_BASS_CROSSOVER_HZ);

    let mut upper_l = vec![0.0_f32; n];
    let mut upper_r = vec![0.0_f32; n];
    for i in 0..n {
        upper_l[i] = harm_l[i] - bass_l[i];
        upper_r[i] = harm_r[i] - bass_r[i];
    }

    // Stage 3: Mid-Side phantom-center vocal extraction on the upper harmonic band.
    let vocals_mono = extract_centered_vocal_stft(&upper_l, &upper_r, STEM_SAMPLE_RATE as f64);
    let mut other_l = vec![0.0_f32; n];
    let mut other_r = vec![0.0_f32; n];
    for i in 0..n {
        other_l[i] = upper_l[i] - vocals_mono[i];
        other_r[i] = upper_r[i] - vocals_mono[i];
    }

    Ok(SeparatedStems {
        vocals: StereoStem::new(vocals_mono.clone(), vocals_mono, STEM_SAMPLE_RATE),
        drums: StereoStem::new(drums_l, drums_r, STEM_SAMPLE_RATE),
        bass: StereoStem::new(bass_l, bass_r, STEM_SAMPLE_RATE),
        other: StereoStem::new(other_l, other_r, STEM_SAMPLE_RATE),
        sample_rate: STEM_SAMPLE_RATE,
    })
}

/// Forward-backward 2nd-order Butterworth lowpass = exact zero-phase 4th-order Linkwitz-Riley.
fn zero_phase_lr4_lowpass(samples: &[f32], sample_rate: f64, cutoff_hz: f64) -> Vec<f32> {
    let n = samples.len();
    if n == 0 {
        return Vec::new();
    }
    let fc = cutoff_hz.clamp(20.0, sample_rate * 0.45);
    let w0 = 2.0 * PI * fc / sample_rate;
    let cos_w = w0.cos();
    let sin_w = w0.sin();
    let alpha = sin_w / (2.0 * std::f64::consts::FRAC_1_SQRT_2); // Q = 1/sqrt(2) Butterworth

    let b0 = (1.0 - cos_w) * 0.5;
    let b1 = 1.0 - cos_w;
    let b2 = (1.0 - cos_w) * 0.5;
    let a0 = 1.0 + alpha;
    let a1 = -2.0 * cos_w;
    let a2 = 1.0 - alpha;

    let nb0 = b0 / a0;
    let nb1 = b1 / a0;
    let nb2 = b2 / a0;
    let na1 = a1 / a0;
    let na2 = a2 / a0;

    let run_biquad = |input: &[f64]| -> Vec<f64> {
        let mut out = vec![0.0_f64; input.len()];
        let mut z1 = 0.0_f64;
        let mut z2 = 0.0_f64;
        for (i, &x) in input.iter().enumerate() {
            let y = nb0 * x + z1;
            z1 = nb1 * x - na1 * y + z2;
            z2 = nb2 * x - na2 * y;
            out[i] = y;
        }
        out
    };

    // Reflect-pad edges slightly to avoid boundary transients during forward-backward filtering.
    let pad = 256usize.min(n.saturating_sub(1));
    let mut padded = Vec::with_capacity(n + 2 * pad);
    for i in (1..=pad).rev() {
        padded.push(samples[i] as f64);
    }
    for &s in samples {
        padded.push(s as f64);
    }
    for i in 1..=pad {
        padded.push(samples[n - 1 - i] as f64);
    }

    let fwd = run_biquad(&padded);
    let mut rev_in = fwd;
    rev_in.reverse();
    let mut bwd = run_biquad(&rev_in);
    bwd.reverse();

    bwd[pad..pad + n].iter().map(|&v| v as f32).collect()
}

fn periodic_hann(n: usize) -> Vec<f64> {
    (0..n)
        .map(|i| 0.5 * (1.0 - (2.0 * PI * i as f64 / n as f64).cos()))
        .collect()
}

struct StftFrames {
    num_frames: usize,
    n_bins: usize,
    re: Vec<f64>,
    im: Vec<f64>,
}

fn stft_forward(samples: &[f32], window: &[f64]) -> StftFrames {
    let n = samples.len();
    let pad = STFT_N_FFT / 2;
    let padded_len = n + 2 * pad;
    let num_frames = if padded_len <= STFT_N_FFT {
        1
    } else {
        (padded_len - STFT_N_FFT).div_ceil(STFT_HOP) + 1
    };
    let n_bins = STFT_N_FFT / 2 + 1;
    let mut out_re = vec![0.0_f64; num_frames * n_bins];
    let mut out_im = vec![0.0_f64; num_frames * n_bins];
    let mut buf_re = vec![0.0_f64; STFT_N_FFT];
    let mut buf_im = vec![0.0_f64; STFT_N_FFT];

    for frame in 0..num_frames {
        let start = frame * STFT_HOP;
        for i in 0..STFT_N_FFT {
            let idx = start + i;
            let s = if idx >= pad && idx < pad + n {
                samples[idx - pad] as f64
            } else {
                0.0
            };
            buf_re[i] = s * window[i];
            buf_im[i] = 0.0;
        }
        fft_in_place(&mut buf_re, &mut buf_im, false);
        let row = frame * n_bins;
        out_re[row..row + n_bins].copy_from_slice(&buf_re[..n_bins]);
        out_im[row..row + n_bins].copy_from_slice(&buf_im[..n_bins]);
    }

    StftFrames {
        num_frames,
        n_bins,
        re: out_re,
        im: out_im,
    }
}

fn stft_inverse(frames: &StftFrames, window: &[f64], out_len: usize) -> Vec<f32> {
    let pad = STFT_N_FFT / 2;
    let total_padded = (frames.num_frames.saturating_sub(1)) * STFT_HOP + STFT_N_FFT;
    let mut acc = vec![0.0_f64; total_padded.max(out_len + 2 * pad)];
    let mut norm = vec![0.0_f64; acc.len()];
    let mut buf_re = vec![0.0_f64; STFT_N_FFT];
    let mut buf_im = vec![0.0_f64; STFT_N_FFT];

    for frame in 0..frames.num_frames {
        let row = frame * frames.n_bins;
        buf_re[..frames.n_bins].copy_from_slice(&frames.re[row..row + frames.n_bins]);
        buf_im[..frames.n_bins].copy_from_slice(&frames.im[row..row + frames.n_bins]);
        // Reconstruct Hermitian conjugate symmetry for real-valued IFFT.
        for k in 1..(STFT_N_FFT / 2) {
            buf_re[STFT_N_FFT - k] = buf_re[k];
            buf_im[STFT_N_FFT - k] = -buf_im[k];
        }
        fft_in_place(&mut buf_re, &mut buf_im, true);

        let start = frame * STFT_HOP;
        for i in 0..STFT_N_FFT {
            let w = window[i];
            acc[start + i] += buf_re[i] * w;
            norm[start + i] += w * w;
        }
    }

    let mut out = vec![0.0_f32; out_len];
    for (i, sample) in out.iter_mut().enumerate() {
        let idx = pad + i;
        let denom = norm[idx];
        *sample = if denom > 1e-8 {
            (acc[idx] / denom) as f32
        } else {
            0.0
        };
    }
    out
}

fn median_slice(buf: &mut [f64]) -> f64 {
    let mid = buf.len() / 2;
    buf.select_nth_unstable_by(mid, |a, b| a.total_cmp(b));
    buf[mid]
}

fn extract_percussive_stft(left: &[f32], right: &[f32]) -> (Vec<f32>, Vec<f32>) {
    let n = left.len();
    let window = periodic_hann(STFT_N_FFT);
    let mut stft_l = stft_forward(left, &window);
    let mut stft_r = stft_forward(right, &window);
    let nf = stft_l.num_frames;
    let nb = stft_l.n_bins;

    let mut mag = vec![0.0_f64; nf * nb];
    for idx in 0..(nf * nb) {
        let pl = stft_l.re[idx] * stft_l.re[idx] + stft_l.im[idx] * stft_l.im[idx];
        let pr = stft_r.re[idx] * stft_r.re[idx] + stft_r.im[idx] * stft_r.im[idx];
        mag[idx] = (pl + pr).sqrt();
    }

    let t_rad = HPSS_TIME_KERNEL / 2;
    let f_rad = HPSS_FREQ_KERNEL / 2;
    let mut harm_med = vec![0.0_f64; nf * nb];
    let mut perc_med = vec![0.0_f64; nf * nb];
    let mut scratch = Vec::with_capacity(HPSS_TIME_KERNEL.max(HPSS_FREQ_KERNEL));

    // Harmonic estimate: median across time frames per frequency bin.
    for f in 0..nb {
        for t in 0..nf {
            scratch.clear();
            let t0 = t.saturating_sub(t_rad);
            let t1 = (t + t_rad).min(nf - 1);
            for tt in t0..=t1 {
                scratch.push(mag[tt * nb + f]);
            }
            harm_med[t * nb + f] = median_slice(&mut scratch);
        }
    }

    // Percussive estimate: median across frequency bins per time frame.
    for t in 0..nf {
        let row = t * nb;
        for f in 0..nb {
            scratch.clear();
            let f0 = f.saturating_sub(f_rad);
            let f1 = (f + f_rad).min(nb - 1);
            for ff in f0..=f1 {
                scratch.push(mag[row + ff]);
            }
            perc_med[row + f] = median_slice(&mut scratch);
        }
    }

    // Apply Wiener percussive mask to both stereo channels identically.
    for idx in 0..(nf * nb) {
        let p2 = perc_med[idx] * perc_med[idx];
        let h2 = harm_med[idx] * harm_med[idx];
        let mask_p = p2 / (p2 + h2 + 1e-18);
        stft_l.re[idx] *= mask_p;
        stft_l.im[idx] *= mask_p;
        stft_r.re[idx] *= mask_p;
        stft_r.im[idx] *= mask_p;
    }

    (
        stft_inverse(&stft_l, &window, n),
        stft_inverse(&stft_r, &window, n),
    )
}

#[inline]
fn vocal_band_weight(freq_hz: f64) -> f64 {
    if freq_hz <= 180.0 {
        0.0
    } else if freq_hz < 300.0 {
        let u = (freq_hz - 180.0) / 120.0;
        0.5 * (1.0 - (PI * u).cos())
    } else if freq_hz <= 4500.0 {
        1.0
    } else if freq_hz < 8500.0 {
        let u = (freq_hz - 4500.0) / 4000.0;
        0.1 + 0.9 * 0.5 * (1.0 + (PI * u).cos())
    } else {
        0.1
    }
}

fn extract_centered_vocal_stft(left: &[f32], right: &[f32], sample_rate: f64) -> Vec<f32> {
    let n = left.len();
    let mut mid = vec![0.0_f32; n];
    let mut side = vec![0.0_f32; n];
    for i in 0..n {
        mid[i] = 0.5 * (left[i] + right[i]);
        side[i] = 0.5 * (left[i] - right[i]);
    }

    let window = periodic_hann(STFT_N_FFT);
    let mut stft_m = stft_forward(&mid, &window);
    let stft_s = stft_forward(&side, &window);
    let nf = stft_m.num_frames;
    let nb = stft_m.n_bins;

    let bin_hz = sample_rate / STFT_N_FFT as f64;
    let band_weights: Vec<f64> = (0..nb)
        .map(|k| vocal_band_weight(k as f64 * bin_hz))
        .collect();

    for t in 0..nf {
        let row = t * nb;
        for (k, &band_w) in band_weights.iter().enumerate().take(nb) {
            let idx = row + k;
            let pm = stft_m.re[idx] * stft_m.re[idx] + stft_m.im[idx] * stft_m.im[idx];
            let ps = stft_s.re[idx] * stft_s.re[idx] + stft_s.im[idx] * stft_s.im[idx];
            // Phantom-center energy: 1.0 when L == R (ps == 0), 0.0 when wide/panned (ps >= pm).
            let center = (pm - ps).max(0.0) / (pm + 1e-18);
            let mask = (center * band_w).clamp(0.0, 1.0);
            stft_m.re[idx] *= mask;
            stft_m.im[idx] *= mask;
        }
    }

    stft_inverse(&stft_m, &window, n)
}

/// In-place radix-2 Cooley-Tukey FFT (`inverse = true` divides by `N`).
fn fft_in_place(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len();
    debug_assert!(n.is_power_of_two() && im.len() == n);

    let mut j = 0usize;
    for i in 1..n {
        let mut bit = n >> 1;
        while (j & bit) != 0 {
            j ^= bit;
            bit >>= 1;
        }
        j ^= bit;
        if i < j {
            re.swap(i, j);
            im.swap(i, j);
        }
    }

    let sign = if inverse { 1.0 } else { -1.0 };
    let mut len = 2usize;
    while len <= n {
        let half = len >> 1;
        let angle = sign * 2.0 * PI / len as f64;
        let w_re = angle.cos();
        let w_im = angle.sin();
        let mut start = 0usize;
        while start < n {
            let mut cur_re = 1.0_f64;
            let mut cur_im = 0.0_f64;
            for k in 0..half {
                let u = start + k;
                let v = u + half;
                let t_re = cur_re * re[v] - cur_im * im[v];
                let t_im = cur_re * im[v] + cur_im * re[v];
                re[v] = re[u] - t_re;
                im[v] = im[u] - t_im;
                re[u] += t_re;
                im[u] += t_im;

                let next_re = cur_re * w_re - cur_im * w_im;
                let next_im = cur_re * w_im + cur_im * w_re;
                cur_re = next_re;
                cur_im = next_im;
            }
            start += len;
        }
        len <<= 1;
    }

    if inverse {
        let inv_n = 1.0 / n as f64;
        for i in 0..n {
            re[i] *= inv_n;
            im[i] *= inv_n;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Measures RMS energy of a mono/stereo stem in a narrow target band via DFT correlation.
    fn tone_rms(stem: &StereoStem, freq_hz: f64, stereo_side: bool) -> f64 {
        let n = stem.frames();
        let sr = stem.sample_rate as f64;
        let mut cos_sum = 0.0_f64;
        let mut sin_sum = 0.0_f64;
        for i in 0..n {
            let s = if stereo_side {
                0.5 * (stem.left[i] as f64 - stem.right[i] as f64)
            } else {
                0.5 * (stem.left[i] as f64 + stem.right[i] as f64)
            };
            let phase = 2.0 * PI * freq_hz * (i as f64 / sr);
            cos_sum += s * phase.cos();
            sin_sum += s * phase.sin();
        }
        let amp = 2.0 * (cos_sum * cos_sum + sin_sum * sin_sum).sqrt() / n as f64;
        amp * std::f64::consts::FRAC_1_SQRT_2
    }

    /// Measures peak impulse energy around scheduled drum hit sample indices.
    fn drum_hit_window_rms(stem: &StereoStem, hit_indices: &[usize], half_window: usize) -> f64 {
        let n = stem.frames();
        let mut sum_sq = 0.0_f64;
        let mut count = 0usize;
        for &center in hit_indices {
            let lo = center.saturating_sub(half_window);
            let hi = (center + half_window).min(n);
            for i in lo..hi {
                let l = stem.left[i] as f64;
                let r = stem.right[i] as f64;
                sum_sq += 0.5 * (l * l + r * r);
                count += 1;
            }
        }
        (sum_sq / count.max(1) as f64).sqrt()
    }

    #[test]
    fn pure_rust_stem_separator_isolates_four_stems_and_roundtrips_disk_cache() {
        let tmp = std::env::temp_dir().join(format!("kino-ml-stems-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).expect("create temp data dir");

        let sr = STEM_SAMPLE_RATE;
        let duration_s = 1.5_f64;
        let n = (sr as f64 * duration_s) as usize;

        let mut mix_l = vec![0.0_f32; n];
        let mut mix_r = vec![0.0_f32; n];
        let hit_indices = [12_000usize, 36_000usize, 60_000usize];

        for i in 0..n {
            let t = i as f64 / sr as f64;
            // 1. 80 Hz centered bass.
            let bass = 0.25 * (2.0 * PI * 80.0 * t).sin();
            // 2. 2 kHz centered vocal.
            let vocal = 0.22 * (2.0 * PI * 2000.0 * t).sin();
            // 3. Wide stereo pad at 650 Hz (opposite phase L/R -> pure Side stereo image).
            let pad = 0.20 * (2.0 * PI * 650.0 * t).sin();
            mix_l[i] = (bass + vocal + pad) as f32;
            mix_r[i] = (bass + vocal - pad) as f32;
        }

        // 4. Sharp broadband percussive drum impulses (short deterministic burst).
        let mut lcg: u64 = 0x9E37_79B9_7F4A_7C15;
        for &center in &hit_indices {
            for k in 0..240usize {
                let idx = center + k;
                if idx >= n {
                    break;
                }
                lcg = lcg.wrapping_mul(6364136223846793005).wrapping_add(1);
                let noise = (((lcg >> 33) as f64 / u32::MAX as f64) * 2.0 - 1.0)
                    * (-((k as f64) / 48.0)).exp();
                let impulse = (0.45 * noise) as f32;
                mix_l[idx] += impulse;
                mix_r[idx] += impulse;
            }
        }

        let mut sep = StemSeparator::new(&tmp);
        assert!(!sep.has_local_model());

        let result = sep
            .separate_or_load(&tmp, "synthetic-4stem-mix", &mix_l, &mix_r, sr)
            .expect("separate stems");
        assert_eq!(result.backend, StemBackend::PureRustFallback);
        let paths = result.paths.as_ref().expect("cache paths populated");
        assert!(paths.all_exist());

        let stems = &result.stems;

        // 1. 80 Hz bass dominates the bass stem.
        let bass_80 = tone_rms(&stems.bass, 80.0, false);
        let vocal_80 = tone_rms(&stems.vocals, 80.0, false);
        let other_80 = tone_rms(&stems.other, 80.0, false);
        assert!(
            bass_80 > vocal_80 * 10.0 && bass_80 > other_80 * 5.0,
            "80 Hz bass should isolate into bass stem: bass={bass_80:.4}, vocal={vocal_80:.4}, other={other_80:.4}"
        );

        // 2. 2 kHz centered vocal dominates the vocals stem.
        let vocal_2k = tone_rms(&stems.vocals, 2000.0, false);
        let bass_2k = tone_rms(&stems.bass, 2000.0, false);
        let other_2k = tone_rms(&stems.other, 2000.0, false);
        assert!(
            vocal_2k > bass_2k * 20.0 && vocal_2k > other_2k * 5.0,
            "2 kHz centered vocal should isolate into vocals stem: vocal={vocal_2k:.4}, bass={bass_2k:.4}, other={other_2k:.4}"
        );

        // 3. Wide stereo 650 Hz pad dominates the other stem (zero leakage to mono-centered vocals).
        let other_pad = tone_rms(&stems.other, 650.0, true);
        let vocal_pad = tone_rms(&stems.vocals, 650.0, true);
        let bass_pad = tone_rms(&stems.bass, 650.0, true);
        assert!(
            other_pad > 0.10 && vocal_pad < 1e-4 && other_pad > bass_pad * 10.0,
            "wide stereo pad should isolate into other stem: other={other_pad:.4}, vocal={vocal_pad:.6}, bass={bass_pad:.4}"
        );

        // 4. Sharp percussive impulses capture strong energy in drums vs quiet off-beat frames.
        let drums_on_hit = drum_hit_window_rms(&stems.drums, &hit_indices, 160);
        let drums_off_hit = drum_hit_window_rms(&stems.drums, &[24_000, 48_000], 160);
        assert!(
            drums_on_hit > drums_off_hit * 4.0 && drums_on_hit > 0.05,
            "percussive drum hits should dominate drums stem on-hit vs off-hit: on={drums_on_hit:.4}, off={drums_off_hit:.4}"
        );

        // 5. Reconstruction conservation check: vocals + drums + bass + other ~= original mix.
        let mut max_err = 0.0_f32;
        for i in 0..n {
            let sum_l = stems.vocals.left[i]
                + stems.drums.left[i]
                + stems.bass.left[i]
                + stems.other.left[i];
            max_err = max_err.max((sum_l - mix_l[i]).abs());
        }
        assert!(
            max_err < 1e-4,
            "stems should reconstruct mix cleanly, max_err={max_err}"
        );

        // 6. Disk cache roundtrip loads all 4 WAVs from <data_dir>/cache/stems/<key>/.
        let cached = sep
            .separate_or_load(&tmp, "synthetic-4stem-mix", &mix_l, &mix_r, sr)
            .expect("load cached stems");
        assert_eq!(cached.backend, StemBackend::DiskCache);
        assert_eq!(cached.stems.vocals.frames(), n);
        assert_eq!(cached.stems.drums.frames(), n);
        assert_eq!(cached.stems.bass.frames(), n);
        assert_eq!(cached.stems.other.frames(), n);
        assert!(
            (cached.stems.vocals.rms() - stems.vocals.rms()).abs() < 1e-3,
            "cached vocals WAV RMS mismatch"
        );

        let _ = fs::remove_dir_all(&tmp);
    }
}
