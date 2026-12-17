//! Local voice isolation: separates dialogue ("voice") from background sound.
//!
//! Matches `backend/voice/isolate.mjs`, `backend/voice/dpdfnet-runner.mjs`,
//! `backend/voice/model.mjs`, and `backend/voice/lag.mjs`:
//! - `Rnnoise`: pure-Rust `nnnoiseless 0.5.2` (48 kHz, 480-sample frames, zero external
//!   model file needed, instant startup, works offline out of the box).
//! - `Dpdfnet`: `ort 2.0` runner for the 10.6 MB `dpdfnet2_48khz_hr.onnx` model with
//!   30 s overlapping chunk crossfades (1 s lookbehind, 0.2 s lookahead, 5 ms fade) and
//!   cancellation support.
//! - `Apple`: trait hook (`AppleVoiceIsolator`) that `kino-platform` (`kino-voice`) plugs into.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use nnnoiseless::DenoiseState;
use ort::session::Session;
use ort::value::TensorRef;
use serde::{Deserialize, Serialize};

use crate::MlError;
use crate::onnx::{OnnxRuntimeManager, OnnxSessionConfig};

/// Canonical voice isolation sample rate (48 kHz mono float).
pub const VOICE_SAMPLE_RATE: u32 = 48_000;
/// RNNoise frame length in samples (10 ms at 48 kHz).
pub const RNNOISE_FRAME_SIZE: usize = DenoiseState::FRAME_SIZE;

/// Chunking constants matching `backend/voice/dpdfnet-runner.mjs`.
pub const DPDFNET_PIECE_SAMPLES: usize = 30 * VOICE_SAMPLE_RATE as usize;
pub const DPDFNET_BEFORE_SAMPLES: usize = VOICE_SAMPLE_RATE as usize;
pub const DPDFNET_AFTER_SAMPLES: usize = (VOICE_SAMPLE_RATE as usize) / 5; // 0.2 s
pub const DPDFNET_FADE_SAMPLES: usize = (VOICE_SAMPLE_RATE as usize) / 200; // 5 ms = 240 samples

/// Default lag search limits in samples (matching `backend/voice/isolate.mjs MAX_LAG`).
pub const MAX_LAG_DPDFNET: usize = 4_800;
pub const MAX_LAG_APPLE: usize = 24_000;
pub const MAX_LAG_RNNOISE: usize = 4_800;

/// Pinned metadata for the DPDFNet2 48 kHz HR model (matching `backend/voice/model.mjs`).
#[derive(Debug, Clone, Copy)]
pub struct DpdfnetModelSpec {
    pub name: &'static str,
    pub file: &'static str,
    pub url: &'static str,
    pub bytes: u64,
    pub sha256: &'static str,
}

pub const DPDFNET_MODEL: DpdfnetModelSpec = DpdfnetModelSpec {
    name: "DPDFNet2 48 kHz HR",
    file: "dpdfnet2_48khz_hr.onnx",
    url: "https://github.com/k2-fsa/sherpa-onnx/releases/download/speech-enhancement-models/dpdfnet2_48khz_hr.onnx",
    bytes: 10_596_848,
    sha256: "0b399f8a58dc4d70d8cd97541f5c39869406145193b957d00a03b66070944928",
};

/// Voice isolation engine selection.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum VoiceIsolationEngine {
    /// Picks the best available engine in priority order: `Dpdfnet`, `Apple`, `Rnnoise`.
    Auto,
    /// DPDFNet2 48 kHz HR via ONNX Runtime (`ort 2.0`).
    Dpdfnet,
    /// Apple AUSoundIsolation via `AppleVoiceIsolator` (`kino-platform` / `kino-voice`).
    Apple,
    /// Pure-Rust RNNoise (`nnnoiseless`), always available offline.
    Rnnoise,
}

/// Which stem a caller wants to keep as primary.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum StemKind {
    Voice,
    Background,
}

/// Status of one voice isolation engine on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineAvailability {
    pub engine: VoiceIsolationEngine,
    pub available: bool,
    pub reason: Option<String>,
    pub model_downloaded: Option<bool>,
}

/// Options for running voice isolation over 48 kHz mono float samples.
#[derive(Debug, Clone)]
pub struct VoiceIsolationOptions {
    pub engine: VoiceIsolationEngine,
    /// 0.0 keeps original sound, 1.0 keeps full isolated voice (default 1.0).
    pub amount: f32,
    pub keep: StemKind,
    /// Optional explicit path to `dpdfnet2_48khz_hr.onnx`.
    pub dpdfnet_model_path: Option<PathBuf>,
    /// Optional ONNX session config (defaults to 2 intra threads, non-spinning).
    pub onnx_config: OnnxSessionConfig,
}

impl Default for VoiceIsolationOptions {
    fn default() -> Self {
        Self {
            engine: VoiceIsolationEngine::Auto,
            amount: 1.0,
            keep: StemKind::Voice,
            dpdfnet_model_path: None,
            onnx_config: OnnxSessionConfig::default(),
        }
    }
}

/// Result of splitting a 48 kHz mono signal into voice and background stems.
#[derive(Debug, Clone)]
pub struct VoiceIsolationResult {
    /// Isolated (or wet/dry mixed) voice stem, same length as input.
    pub voice: Vec<f32>,
    /// Residual background stem (`original - voice`), same length as input.
    pub background: Vec<f32>,
    pub sample_rate: u32,
    pub engine: VoiceIsolationEngine,
    /// Measured sample delay removed when aligning engine output to input.
    pub lag_samples: usize,
    /// Normalized cross-correlation strength of the alignment (0..=1).
    pub lag_strength: f64,
    /// Average voice activity probability reported by RNNoise (when RNNoise ran).
    pub vad_mean: Option<f32>,
    /// Note explaining why `Auto` skipped higher-priority engines, if any.
    pub note: Option<String>,
    /// The engine's own output, kept only when its delay could not be measured (strength under
    /// 0.2, a silent output): the stems then use lag 0, and a caller that remembers this engine's
    /// delay (`isolate.mjs engine-lags.json`) can line it up again with [`mix_stems`].
    pub unaligned: Option<Vec<f32>>,
}

/// Trait hook implemented by `kino-platform` (`kino-voice` / Apple `AUSoundIsolation`).
pub trait AppleVoiceIsolator: Send + Sync {
    /// True if Apple sound isolation is available on this macOS version and helper binary.
    fn is_available(&self) -> bool;

    /// Human-readable explanation when unavailable.
    fn unavailable_reason(&self) -> Option<String> {
        if self.is_available() {
            None
        } else {
            Some("Apple voice isolation is not available on this system.".to_string())
        }
    }

    /// Isolate voice from 48 kHz mono `f32` samples in `[-1.0, 1.0]`.
    fn isolate_48khz_mono(&self, samples: &[f32], cancel: &AtomicBool)
    -> Result<Vec<f32>, MlError>;
}

/// Resolve the default path for `dpdfnet2_48khz_hr.onnx` (checking `KINO_VOICE_MODEL` first).
pub fn default_dpdfnet_model_path(model_dir: Option<&Path>) -> Option<PathBuf> {
    if let Ok(env_path) = std::env::var("KINO_VOICE_MODEL") {
        let trimmed = env_path.trim();
        if !trimmed.is_empty() {
            return Some(PathBuf::from(trimmed));
        }
    }
    if let Some(dir) = model_dir {
        return Some(dir.join(DPDFNET_MODEL.file));
    }
    if let Ok(data_dir) = std::env::var("MOTION_DATA_DIR") {
        let trimmed = data_dir.trim();
        if !trimmed.is_empty() {
            return Some(
                PathBuf::from(trimmed)
                    .join("models")
                    .join(DPDFNET_MODEL.file),
            );
        }
    }
    None
}

// ---- Pure-Rust RNNoise (`nnnoiseless`) ------------------------------------------------------

/// Output of pure-Rust RNNoise denoising over a 48 kHz mono signal.
#[derive(Debug, Clone)]
pub struct RnnoiseOutput {
    pub samples: Vec<f32>,
    pub vad_mean: f32,
}

/// Denoise 48 kHz mono `f32` samples in `[-1.0, 1.0]` using pure-Rust `nnnoiseless` (RNNoise).
///
/// Works completely offline with zero external model files and instant startup.
/// Accounts for RNNoise's 1-frame (480-sample) analysis/synthesis latency by feeding
/// one trailing zero frame and discarding the initial warm-up frame so the output aligns
/// cleanly with the input and has identical length.
pub fn isolate_rnnoise(
    samples: &[f32],
    cancel: &AtomicBool,
    mut on_progress: Option<&mut dyn FnMut(f32)>,
) -> Result<RnnoiseOutput, MlError> {
    if cancel.load(Ordering::Relaxed) {
        return Err(MlError::Cancelled);
    }
    if samples.is_empty() {
        return Ok(RnnoiseOutput {
            samples: Vec::new(),
            vad_mean: 0.0,
        });
    }

    const SCALE: f32 = 32_768.0;
    const INV_SCALE: f32 = 1.0 / 32_768.0;

    let mut state = DenoiseState::new();
    let mut in_buf = [0.0_f32; RNNOISE_FRAME_SIZE];
    let mut out_buf = [0.0_f32; RNNOISE_FRAME_SIZE];

    let total_input_frames = samples.len().div_ceil(RNNOISE_FRAME_SIZE);
    let mut output = Vec::with_capacity((total_input_frames + 1) * RNNOISE_FRAME_SIZE);
    let mut vad_sum = 0.0_f64;
    let mut vad_count = 0usize;

    for frame_idx in 0..total_input_frames {
        if cancel.load(Ordering::Relaxed) {
            return Err(MlError::Cancelled);
        }
        let start = frame_idx * RNNOISE_FRAME_SIZE;
        let end = (start + RNNOISE_FRAME_SIZE).min(samples.len());
        let len = end - start;
        for i in 0..len {
            in_buf[i] = (samples[start + i].clamp(-1.0, 1.0)) * SCALE;
        }
        in_buf[len..].fill(0.0);

        let vad = state.process_frame(&mut out_buf, &in_buf);
        vad_sum += vad as f64;
        vad_count += 1;

        // Drop the very first warm-up frame (480 samples) so output aligns with input.
        if frame_idx > 0 {
            for &sample in &out_buf {
                output.push((sample * INV_SCALE).clamp(-1.0, 1.0));
            }
        }

        if let Some(cb) = on_progress.as_deref_mut()
            && (frame_idx % 20 == 0 || frame_idx + 1 == total_input_frames)
        {
            cb((frame_idx + 1) as f32 / total_input_frames as f32);
        }
    }

    // Flush one trailing zero frame to recover the final 480 samples shifted by lookahead.
    in_buf.fill(0.0);
    state.process_frame(&mut out_buf, &in_buf);
    for &sample in &out_buf {
        output.push((sample * INV_SCALE).clamp(-1.0, 1.0));
    }

    output.truncate(samples.len());
    let vad_mean = if vad_count > 0 {
        (vad_sum / vad_count as f64) as f32
    } else {
        0.0
    };

    Ok(RnnoiseOutput {
        samples: output,
        vad_mean,
    })
}

// ---- Chunked Crossfade Helper (DPDFNet 30 s piece runner) -----------------------------------

/// Chunking parameters for overlapping window voice enhancement.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ChunkCrossfadeConfig {
    pub piece_samples: usize,
    pub before_samples: usize,
    pub after_samples: usize,
    pub fade_samples: usize,
}

impl Default for ChunkCrossfadeConfig {
    fn default() -> Self {
        Self {
            piece_samples: DPDFNET_PIECE_SAMPLES,
            before_samples: DPDFNET_BEFORE_SAMPLES,
            after_samples: DPDFNET_AFTER_SAMPLES,
            fade_samples: DPDFNET_FADE_SAMPLES,
        }
    }
}

/// Process a mono signal in overlapping chunks with lookbehind, lookahead, linear 5 ms
/// crossfade between adjacent pieces, cancellation, and progress reporting.
///
/// Mirrors `backend/voice/dpdfnet-runner.mjs` exactly.
pub fn run_chunked_crossfade<F>(
    samples: &[f32],
    cfg: ChunkCrossfadeConfig,
    cancel: &AtomicBool,
    mut on_progress: Option<&mut dyn FnMut(f32)>,
    mut process_window: F,
) -> Result<Vec<f32>, MlError>
where
    F: FnMut(&[f32]) -> Result<Vec<f32>, MlError>,
{
    if cancel.load(Ordering::Relaxed) {
        return Err(MlError::Cancelled);
    }
    if samples.is_empty() {
        return Ok(Vec::new());
    }
    if cfg.piece_samples == 0 {
        return Err(MlError::InvalidInput(
            "piece_samples must be greater than zero".to_string(),
        ));
    }

    let total = samples.len();
    let fade = cfg.fade_samples.min(cfg.piece_samples);
    let mut output = Vec::with_capacity(total);
    let mut held: Option<Vec<f32>> = None;

    let mut start = 0usize;
    while start < total {
        if cancel.load(Ordering::Relaxed) {
            return Err(MlError::Cancelled);
        }
        let end = (start + cfg.piece_samples).min(total);
        let from = start.saturating_sub(cfg.before_samples);
        let to = (end + cfg.after_samples).min(total);

        let cleaned = process_window(&samples[from..to])?;
        if cleaned.len() < (end - from) {
            return Err(MlError::Ml(format!(
                "Chunk processor returned {} samples, expected at least {}",
                cleaned.len(),
                end - from
            )));
        }

        let keep_from = if held.is_some() {
            start.saturating_sub(fade)
        } else {
            start
        };
        let slice_start = keep_from - from;
        let slice_end = end - from;
        let mut piece = cleaned[slice_start..slice_end].to_vec();

        if let Some(prev_tail) = held.take() {
            let overlap = fade.min(prev_tail.len()).min(piece.len());
            for i in 0..overlap {
                let fade_in = (i as f32 + 0.5) / overlap as f32;
                piece[i] = prev_tail[i] * (1.0 - fade_in) + piece[i] * fade_in;
            }
        }

        let is_last = end == total;
        if is_last || fade == 0 || piece.len() <= fade {
            output.extend_from_slice(&piece);
            held = None;
        } else {
            let split = piece.len() - fade;
            output.extend_from_slice(&piece[..split]);
            held = Some(piece[split..].to_vec());
        }

        if let Some(cb) = on_progress.as_deref_mut() {
            cb(end as f32 / total as f32);
        }

        start = end;
    }

    Ok(output)
}

// ---- DPDFNet ONNX Runner (`ort 2.0`) --------------------------------------------------------

/// DPDFNet2 48 kHz HR runner backed by `ort 2.0`.
///
/// Supports waveform-in/waveform-out DPDFNet ONNX graphs and validates model presence cleanly.
/// Honors `OnnxSessionConfig` (2 intra-op threads, non-spinning, CoreML EP with CPU fallback).
pub struct DpdfnetIsolator {
    session: Session,
    model_path: PathBuf,
    chunk_config: ChunkCrossfadeConfig,
}

impl DpdfnetIsolator {
    /// Load `dpdfnet2_48khz_hr.onnx` via `OnnxRuntimeManager`.
    pub fn load(
        onnx: &OnnxRuntimeManager,
        model_path: &Path,
        config: Option<&OnnxSessionConfig>,
    ) -> Result<Self, MlError> {
        if !model_path.is_file() {
            return Err(MlError::ModelUnavailable(format!(
                "DPDFNet model not found at {}. Download {} ({} bytes) or use engine \"rnnoise\", which works offline.",
                model_path.display(),
                DPDFNET_MODEL.file,
                DPDFNET_MODEL.bytes,
            )));
        }
        let session = onnx.load_session(model_path, config)?;
        Ok(Self {
            session,
            model_path: model_path.to_path_buf(),
            chunk_config: ChunkCrossfadeConfig::default(),
        })
    }

    pub fn model_path(&self) -> &Path {
        &self.model_path
    }

    pub fn with_chunk_config(mut self, chunk_config: ChunkCrossfadeConfig) -> Self {
        self.chunk_config = chunk_config;
        self
    }

    /// Run DPDFNet across 48 kHz mono samples in 30 s overlapping chunks with 5 ms crossfade.
    pub fn isolate_48khz_mono(
        &mut self,
        samples: &[f32],
        cancel: &AtomicBool,
        on_progress: Option<&mut dyn FnMut(f32)>,
    ) -> Result<Vec<f32>, MlError> {
        let session = &mut self.session;
        run_chunked_crossfade(samples, self.chunk_config, cancel, on_progress, |window| {
            run_dpdfnet_window(session, window)
        })
    }
}

fn run_dpdfnet_window(session: &mut Session, window: &[f32]) -> Result<Vec<f32>, MlError> {
    let inputs = session.inputs();
    if inputs.is_empty() {
        return Err(MlError::Ml(
            "DPDFNet ONNX session exposes no input tensors".to_string(),
        ));
    }

    // DPDFNet waveform exports take either [1, T] or [T] float32 input.
    let first_input_name = inputs[0].name().to_string();
    let shape: Vec<usize> = match inputs[0].dtype().tensor_shape() {
        Some(dims) if dims.len() == 1 => vec![window.len()],
        _ => vec![1, window.len()],
    };

    let input_tensor = TensorRef::from_array_view((shape, window))
        .map_err(|err| MlError::Ml(format!("Failed to build DPDFNet input tensor: {err}")))?;

    let outputs = session
        .run(ort::inputs![first_input_name.as_str() => input_tensor])
        .map_err(|err| MlError::Ml(format!("DPDFNet ONNX inference failed: {err}")))?;

    if outputs.len() == 0 {
        return Err(MlError::Ml(
            "DPDFNet ONNX session returned no output tensors".to_string(),
        ));
    }
    let (_, data) = outputs[0]
        .try_extract_tensor::<f32>()
        .map_err(|err| MlError::Ml(format!("Failed to extract DPDFNet float32 output: {err}")))?;

    let mut out = Vec::with_capacity(window.len());
    out.extend_from_slice(&data[..data.len().min(window.len())]);
    if out.len() < window.len() {
        out.resize(window.len(), 0.0);
    }
    Ok(out)
}

// ---- Alignment (FFT Cross-Correlation) & Stem Mixing ----------------------------------------

/// Result of lag alignment between input and isolated engine output.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LagMeasurement {
    pub lag: usize,
    pub strength: f64,
}

/// In-place radix-2 Cooley-Tukey FFT over complex arrays `(re, im)`.
/// Matches `backend/voice/lag.mjs fft()`.
pub(crate) fn fft_in_place(re: &mut [f64], im: &mut [f64], inverse: bool) {
    let n = re.len();
    debug_assert_eq!(n, im.len());
    debug_assert!(n.is_power_of_two());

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

    let mut size = 2usize;
    while size <= n {
        let angle = (if inverse { 2.0 } else { -2.0 }) * std::f64::consts::PI / size as f64;
        let step_re = angle.cos();
        let step_im = angle.sin();
        let half = size >> 1;
        let mut start = 0usize;
        while start < n {
            let mut w_re = 1.0;
            let mut w_im = 0.0;
            for k in 0..half {
                let a = start + k;
                let b = a + half;
                let t_re = re[b] * w_re - im[b] * w_im;
                let t_im = re[b] * w_im + im[b] * w_re;
                re[b] = re[a] - t_re;
                im[b] = im[a] - t_im;
                re[a] += t_re;
                im[a] += t_im;
                let next_re = w_re * step_re - w_im * step_im;
                w_im = w_re * step_im + w_im * step_re;
                w_re = next_re;
            }
            start += size;
        }
        size <<= 1;
    }

    if inverse {
        let inv_n = 1.0 / n as f64;
        for i in 0..n {
            re[i] *= inv_n;
            im[i] *= inv_n;
        }
    }
}

/// Start index of the loudest `length`-sample window in `samples` (stepped by `step`).
pub fn loudest_window(samples: &[f32], length: usize, step: usize) -> usize {
    if samples.len() <= length || step == 0 {
        return 0;
    }
    let mut best = 0usize;
    let mut best_energy = -1.0_f64;
    let mut start = 0usize;
    while start + length <= samples.len() {
        let mut energy = 0.0_f64;
        for &s in &samples[start..start + length] {
            energy += (s as f64) * (s as f64);
        }
        if energy > best_energy {
            best_energy = energy;
            best = start;
        }
        start += step;
    }
    best
}

/// Measure how many samples `late` lags behind `reference`, from `0..=max_lag`.
/// Ported directly from `backend/voice/lag.mjs measureLag()`.
pub fn measure_lag(
    reference: &[f32],
    late: &[f32],
    max_lag: usize,
    window: usize,
) -> LagMeasurement {
    let usable = reference.len().min(late.len());
    let length = window.min(usable);
    if length < 64 {
        return LagMeasurement {
            lag: 0,
            strength: 0.0,
        };
    }

    let start = loudest_window(&reference[..usable], length, VOICE_SAMPLE_RATE as usize);
    let mut size = 1usize;
    while size < 2 * (length + max_lag) {
        size <<= 1;
    }

    let mut a_re = vec![0.0_f64; size];
    let mut a_im = vec![0.0_f64; size];
    let mut b_re = vec![0.0_f64; size];
    let mut b_im = vec![0.0_f64; size];

    let late_end = late.len().min(start + length + max_lag);
    for i in start..late_end {
        a_re[i - start] = late[i] as f64;
    }

    let mut b_energy = 0.0_f64;
    for i in 0..length {
        let v = reference[start + i] as f64;
        b_re[i] = v;
        b_energy += v * v;
    }

    fft_in_place(&mut a_re, &mut a_im, false);
    fft_in_place(&mut b_re, &mut b_im, false);

    for i in 0..size {
        let re = a_re[i] * b_re[i] + a_im[i] * b_im[i];
        let im = a_im[i] * b_re[i] - a_re[i] * b_im[i];
        a_re[i] = re;
        a_im[i] = im;
    }

    fft_in_place(&mut a_re, &mut a_im, true);

    let mut lag = 0usize;
    let mut peak = f64::NEG_INFINITY;
    let limit = max_lag.min(size - 1);
    for (k, &val) in a_re.iter().enumerate().take(limit + 1) {
        if val > peak {
            peak = val;
            lag = k;
        }
    }

    let mut a_energy = 0.0_f64;
    let a_end = late.len().min(start + lag + length);
    for &s in &late[(start + lag).min(late.len())..a_end] {
        a_energy += (s as f64) * (s as f64);
    }

    let strength = if a_energy > 0.0 && b_energy > 0.0 {
        peak / (a_energy * b_energy).sqrt()
    } else {
        0.0
    };

    LagMeasurement { lag, strength }
}

/// Align `isolated` by dropping `lag` leading samples, then mix `voice` and `background` stems
/// so `voice[i] + background[i] == original_mono[i]` (matching `backend/voice/isolate.mjs`).
pub fn mix_stems(
    original_mono: &[f32],
    isolated: &[f32],
    lag: usize,
    amount: f32,
) -> (Vec<f32>, Vec<f32>) {
    let wet = amount.clamp(0.0, 1.0);
    let dry = 1.0 - wet;
    let len = original_mono.len();
    let mut voice = Vec::with_capacity(len);
    let mut background = Vec::with_capacity(len);

    for (i, &orig) in original_mono.iter().enumerate() {
        let iso = isolated.get(i + lag).copied().unwrap_or(0.0);
        let v = wet * iso + dry * orig;
        voice.push(v);
        background.push(orig - v);
    }

    (voice, background)
}

// ---- Unified Voice Isolator Coordinator -----------------------------------------------------

/// Unified local voice isolator coordinating DPDFNet, Apple (`kino-platform`), and RNNoise.
pub struct VoiceIsolator {
    onnx: OnnxRuntimeManager,
    apple: Option<Arc<dyn AppleVoiceIsolator>>,
    model_dir: Option<PathBuf>,
}

impl Default for VoiceIsolator {
    fn default() -> Self {
        Self::new()
    }
}

impl VoiceIsolator {
    pub fn new() -> Self {
        Self {
            onnx: OnnxRuntimeManager::new(),
            apple: None,
            model_dir: None,
        }
    }

    pub fn with_onnx(mut self, onnx: OnnxRuntimeManager) -> Self {
        self.onnx = onnx;
        self
    }

    pub fn with_apple_isolator(mut self, apple: Arc<dyn AppleVoiceIsolator>) -> Self {
        self.apple = Some(apple);
        self
    }

    pub fn with_model_dir(mut self, dir: PathBuf) -> Self {
        self.model_dir = Some(dir);
        self
    }

    /// Report which voice isolation engines are currently available on this computer.
    pub fn available_engines(&self) -> Vec<EngineAvailability> {
        let dpdfnet_model = default_dpdfnet_model_path(self.model_dir.as_deref());
        let dpdfnet_model_exists = dpdfnet_model.as_ref().is_some_and(|p| p.is_file());
        let dpdfnet_reason = match self.onnx.resolve_dylib_path() {
            Ok(_) if dpdfnet_model_exists => None,
            Ok(_) => Some(format!(
                "DPDFNet model {} is not downloaded yet.",
                DPDFNET_MODEL.file
            )),
            Err(err) => Some(err.to_string()),
        };

        let (apple_available, apple_reason) = match &self.apple {
            Some(apple) if apple.is_available() => (true, None),
            Some(apple) => (false, apple.unavailable_reason()),
            None => (
                false,
                Some("Apple voice isolation backend is not registered.".to_string()),
            ),
        };

        vec![
            EngineAvailability {
                engine: VoiceIsolationEngine::Dpdfnet,
                available: dpdfnet_reason.is_none(),
                reason: dpdfnet_reason,
                model_downloaded: Some(dpdfnet_model_exists),
            },
            EngineAvailability {
                engine: VoiceIsolationEngine::Apple,
                available: apple_available,
                reason: apple_reason,
                model_downloaded: None,
            },
            EngineAvailability {
                engine: VoiceIsolationEngine::Rnnoise,
                available: true,
                reason: None,
                model_downloaded: None,
            },
        ]
    }

    /// Split 48 kHz mono `f32` audio into aligned `voice` and `background` stems.
    pub fn isolate_48khz_mono(
        &self,
        samples: &[f32],
        options: &VoiceIsolationOptions,
        cancel: &AtomicBool,
        mut on_progress: Option<&mut dyn FnMut(f32)>,
    ) -> Result<VoiceIsolationResult, MlError> {
        if !options.amount.is_finite() || !(0.0..=1.0).contains(&options.amount) {
            return Err(MlError::InvalidInput(
                "amount must be a finite number from 0.0 to 1.0".to_string(),
            ));
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(MlError::Cancelled);
        }

        let candidates: &[VoiceIsolationEngine] = match options.engine {
            VoiceIsolationEngine::Auto => &[
                VoiceIsolationEngine::Dpdfnet,
                VoiceIsolationEngine::Apple,
                VoiceIsolationEngine::Rnnoise,
            ],
            VoiceIsolationEngine::Dpdfnet => &[VoiceIsolationEngine::Dpdfnet],
            VoiceIsolationEngine::Apple => &[VoiceIsolationEngine::Apple],
            VoiceIsolationEngine::Rnnoise => &[VoiceIsolationEngine::Rnnoise],
        };

        let mut skipped: Vec<String> = Vec::new();
        let mut last_err: Option<MlError> = None;

        for &engine in candidates {
            let attempt = match engine {
                VoiceIsolationEngine::Rnnoise => {
                    let cb = on_progress
                        .as_mut()
                        .map(|f| &mut **f as &mut dyn FnMut(f32));
                    isolate_rnnoise(samples, cancel, cb)
                        .map(|out| (out.samples, Some(out.vad_mean), MAX_LAG_RNNOISE))
                }
                VoiceIsolationEngine::Apple => match &self.apple {
                    Some(apple) if apple.is_available() => apple
                        .isolate_48khz_mono(samples, cancel)
                        .map(|out| (out, None, MAX_LAG_APPLE)),
                    Some(apple) => Err(MlError::ToolUnavailable(
                        apple
                            .unavailable_reason()
                            .unwrap_or_else(|| "Apple voice isolation is unavailable.".to_string()),
                    )),
                    None => Err(MlError::ToolUnavailable(
                        "Apple voice isolation backend is not registered.".to_string(),
                    )),
                },
                VoiceIsolationEngine::Dpdfnet => {
                    let model_path = options
                        .dpdfnet_model_path
                        .clone()
                        .or_else(|| default_dpdfnet_model_path(self.model_dir.as_deref()));
                    match model_path {
                        Some(path) => match DpdfnetIsolator::load(
                            &self.onnx,
                            &path,
                            Some(&options.onnx_config),
                        ) {
                            Ok(mut runner) => {
                                let cb = on_progress
                                    .as_mut()
                                    .map(|f| &mut **f as &mut dyn FnMut(f32));
                                runner
                                    .isolate_48khz_mono(samples, cancel, cb)
                                    .map(|out| (out, None, MAX_LAG_DPDFNET))
                            }
                            Err(err) => Err(err),
                        },
                        None => Err(MlError::ModelUnavailable(format!(
                            "No DPDFNet model path configured for {}.",
                            DPDFNET_MODEL.file
                        ))),
                    }
                }
                VoiceIsolationEngine::Auto => unreachable!(),
            };

            match attempt {
                Ok((isolated, vad_mean, max_lag)) => {
                    let measured = measure_lag(samples, &isolated, max_lag, 1 << 17);
                    let aligned = measured.strength >= 0.2;
                    let lag = if aligned { measured.lag } else { 0 };
                    let (voice, background) = mix_stems(samples, &isolated, lag, options.amount);
                    let note = if skipped.is_empty() {
                        None
                    } else {
                        Some(format!("Skipped {}", skipped.join("; ")))
                    };
                    return Ok(VoiceIsolationResult {
                        voice,
                        background,
                        sample_rate: VOICE_SAMPLE_RATE,
                        engine,
                        lag_samples: lag,
                        lag_strength: measured.strength,
                        vad_mean,
                        note,
                        unaligned: (!aligned).then_some(isolated),
                    });
                }
                Err(MlError::Cancelled) => return Err(MlError::Cancelled),
                Err(err) => {
                    if options.engine != VoiceIsolationEngine::Auto {
                        return Err(err);
                    }
                    skipped.push(format!("{engine:?}: {err}"));
                    last_err = Some(err);
                }
            }
        }

        Err(last_err.unwrap_or_else(|| {
            MlError::Ml(format!(
                "No voice isolation engine succeeded. {}",
                skipped.join("; ")
            ))
        }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn synthetic_noisy_speech_48khz(seconds: f32) -> (Vec<f32>, Vec<f32>) {
        let len = (VOICE_SAMPLE_RATE as f32 * seconds) as usize;
        let mut clean = Vec::with_capacity(len);
        let mut noisy = Vec::with_capacity(len);
        let mut lcg: u64 = 0x5EED_CAFE_1234_5678;

        for i in 0..len {
            let t = i as f32 / VOICE_SAMPLE_RATE as f32;
            // First half: pure broadband hiss/noise. Second half: voiced harmonic speech-like burst + noise.
            let voice = if (0.8..=1.6).contains(&t) {
                let env = ((t - 0.8) / 0.8 * std::f32::consts::PI).sin();
                let f0 = 160.0;
                env * (0.28 * (2.0 * std::f32::consts::PI * f0 * t).sin()
                    + 0.18 * (2.0 * std::f32::consts::PI * f0 * 2.0 * t).sin()
                    + 0.12 * (2.0 * std::f32::consts::PI * f0 * 3.0 * t).sin()
                    + 0.08 * (2.0 * std::f32::consts::PI * f0 * 5.0 * t).sin())
            } else {
                0.0
            };

            lcg = lcg
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            let white = ((lcg >> 33) as f32 / (u32::MAX as f32 / 2.0)) - 1.0;
            let noise = white * 0.08;

            clean.push(voice);
            noisy.push((voice + noise).clamp(-1.0, 1.0));
        }

        (clean, noisy)
    }

    fn rms(slice: &[f32]) -> f32 {
        if slice.is_empty() {
            return 0.0;
        }
        let sum: f64 = slice.iter().map(|&s| (s as f64) * (s as f64)).sum();
        (sum / slice.len() as f64).sqrt() as f32
    }

    #[test]
    fn rnnoise_reduces_noise_floor_and_preserves_length() {
        let (_clean, noisy) = synthetic_noisy_speech_48khz(2.0);
        let cancel = AtomicBool::new(false);
        let mut progress_steps = 0usize;
        let mut on_progress = |_frac: f32| {
            progress_steps += 1;
        };

        let out = isolate_rnnoise(&noisy, &cancel, Some(&mut on_progress)).unwrap();
        assert_eq!(out.samples.len(), noisy.len());
        assert!(progress_steps > 0);

        // Measure noise-only window (0.15 s .. 0.70 s) after RNNoise adapts.
        let noise_start = (0.15 * VOICE_SAMPLE_RATE as f32) as usize;
        let noise_end = (0.70 * VOICE_SAMPLE_RATE as f32) as usize;
        let before_noise_rms = rms(&noisy[noise_start..noise_end]);
        let after_noise_rms = rms(&out.samples[noise_start..noise_end]);

        assert!(
            after_noise_rms < before_noise_rms * 0.5,
            "expected RNNoise to substantially reduce noise floor: before={before_noise_rms:.4}, after={after_noise_rms:.4}"
        );

        // Speech region (0.95 s .. 1.45 s) should retain clear energy above the denoised noise floor.
        let speech_start = (0.95 * VOICE_SAMPLE_RATE as f32) as usize;
        let speech_end = (1.45 * VOICE_SAMPLE_RATE as f32) as usize;
        let speech_rms = rms(&out.samples[speech_start..speech_end]);
        assert!(
            speech_rms > after_noise_rms * 2.0,
            "expected speech energy ({speech_rms:.4}) to stay well above denoised floor ({after_noise_rms:.4})"
        );
    }

    #[test]
    fn rnnoise_honors_cancellation() {
        let cancel = AtomicBool::new(true);
        let input = vec![0.0_f32; RNNOISE_FRAME_SIZE * 4];
        let err = isolate_rnnoise(&input, &cancel, None).unwrap_err();
        assert!(matches!(err, MlError::Cancelled));
    }

    #[test]
    fn chunked_crossfade_preserves_identity_and_handles_boundaries() {
        let input: Vec<f32> = (0..10_000)
            .map(|i| (i as f32 * 0.013).sin() * 0.6)
            .collect();
        let cfg = ChunkCrossfadeConfig {
            piece_samples: 2_400,
            before_samples: 400,
            after_samples: 150,
            fade_samples: 60,
        };
        let cancel = AtomicBool::new(false);
        let mut last_progress = 0.0_f32;
        let mut on_progress = |p: f32| {
            assert!(p >= last_progress);
            last_progress = p;
        };

        let output =
            run_chunked_crossfade(&input, cfg, &cancel, Some(&mut on_progress), |window| {
                Ok(window.to_vec())
            })
            .unwrap();

        assert_eq!(output.len(), input.len());
        assert!((last_progress - 1.0).abs() < 1e-6);
        let max_diff = input
            .iter()
            .zip(output.iter())
            .map(|(a, b)| (a - b).abs())
            .fold(0.0_f32, f32::max);
        assert!(
            max_diff < 1e-6,
            "identity chunk crossfade drifted by {max_diff}"
        );
    }

    #[test]
    fn measure_lag_detects_exact_sample_delay() {
        let len = 8192usize;
        let true_lag = 317usize;
        let reference: Vec<f32> = (0..len)
            .map(|i| {
                let t = i as f32;
                (t * 0.07).sin() * 0.5 + (t * 0.23).cos() * 0.3
            })
            .collect();
        let mut late = vec![0.0_f32; len + true_lag];
        late[true_lag..true_lag + len].copy_from_slice(&reference);

        let measured = measure_lag(&reference, &late, 1024, 4096);
        assert_eq!(measured.lag, true_lag);
        assert!(measured.strength > 0.98, "strength={}", measured.strength);
    }

    #[test]
    fn mix_stems_reconstructs_original_signal() {
        let original = vec![0.4, -0.2, 0.8, -0.5, 0.1];
        let isolated = vec![0.0, 0.3, -0.1, 0.6, -0.4, 0.05];
        let (voice, background) = mix_stems(&original, &isolated, 1, 0.75);
        for i in 0..original.len() {
            assert!((voice[i] + background[i] - original[i]).abs() < 1e-6);
        }
    }

    #[test]
    fn unified_isolator_auto_falls_back_to_rnnoise_offline() {
        let (_clean, noisy) = synthetic_noisy_speech_48khz(0.5);
        let isolator = VoiceIsolator::new().with_onnx(
            OnnxRuntimeManager::new()
                .with_dylib_path(PathBuf::from("/nonexistent/libonnxruntime.dylib")),
        );
        let cancel = AtomicBool::new(false);
        let result = isolator
            .isolate_48khz_mono(&noisy, &VoiceIsolationOptions::default(), &cancel, None)
            .unwrap();
        assert_eq!(result.engine, VoiceIsolationEngine::Rnnoise);
        assert_eq!(result.voice.len(), noisy.len());
        assert_eq!(result.background.len(), noisy.len());
        assert!(result.note.as_deref().unwrap_or("").contains("Skipped"));
    }

    struct StubAppleIsolator;
    impl AppleVoiceIsolator for StubAppleIsolator {
        fn is_available(&self) -> bool {
            true
        }
        fn isolate_48khz_mono(
            &self,
            samples: &[f32],
            _cancel: &AtomicBool,
        ) -> Result<Vec<f32>, MlError> {
            Ok(samples.iter().map(|s| s * 0.5).collect())
        }
    }

    #[test]
    fn apple_trait_hook_integrates_into_voice_isolator() {
        let input = vec![0.2_f32; 1024];
        let isolator = VoiceIsolator::new().with_apple_isolator(Arc::new(StubAppleIsolator));
        let opts = VoiceIsolationOptions {
            engine: VoiceIsolationEngine::Apple,
            amount: 1.0,
            ..Default::default()
        };
        let result = isolator
            .isolate_48khz_mono(&input, &opts, &AtomicBool::new(false), None)
            .unwrap();
        assert_eq!(result.engine, VoiceIsolationEngine::Apple);
        assert!((result.voice[0] - 0.1).abs() < 1e-6);
        assert!((result.background[0] - 0.1).abs() < 1e-6);
    }
}
