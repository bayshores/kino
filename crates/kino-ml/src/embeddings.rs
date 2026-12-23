//! CLAP (512-d audio/text) and SigLIP (768-d vision/text) embeddings and vector math.
//!
//! Includes:
//! - Exact IEEE-754 float16 base64 vector encoding/decoding (little-endian `u16` pairs) so
//!   existing cached `.clap` / `.siglip` vectors and bundled JSON catalogs are 100% compatible.
//! - L2 normalization, dot product, cosine similarity, centered cosine, and mean vector.
//! - Pure-Rust CLAP 48 kHz log-mel spectrogram feature extractor and 10 s windowing.
//! - `image 0.25` SigLIP 224x224 bilinear RGB resize and `[-1, 1]` normalization.
//! - `ort 2.0` + `tokenizers 0.22` wrappers for `Xenova/clap-htsat-unfused` and
//!   `Xenova/siglip-base-patch16-224` honoring the 2-thread non-spinning cap.

use std::path::{Path, PathBuf};

use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64_STANDARD;
use image::DynamicImage;
use image::imageops::FilterType;
use ort::session::Session;
use ort::value::TensorRef;
use serde::{Deserialize, Serialize};
use tokenizers::{PaddingDirection, PaddingParams, PaddingStrategy, Tokenizer, TruncationParams};

use crate::MlError;
use crate::onnx::{OnnxRuntimeManager, OnnxSessionConfig};
use crate::voice::fft_in_place;

/// Canonical CLAP model identifier.
pub const CLAP_MODEL: &str = "Xenova/clap-htsat-unfused";
/// CLAP embedding dimensionality.
pub const CLAP_DIM: usize = 512;
/// CLAP expected audio sample rate.
pub const CLAP_SAMPLE_RATE: u32 = 48_000;
/// CLAP audio window length in seconds.
pub const CLAP_WINDOW_SECONDS: usize = 10;
/// CLAP mel spectrogram constants (`Xenova/clap-htsat-unfused` feature extractor).
pub const CLAP_N_FFT: usize = 1024;
pub const CLAP_HOP_LENGTH: usize = 480;
pub const CLAP_N_MELS: usize = 64;
pub const CLAP_FMIN_HZ: f64 = 50.0;
pub const CLAP_FMAX_HZ: f64 = 14_000.0;
pub const CLAP_MAX_SAMPLES: usize = CLAP_WINDOW_SECONDS * CLAP_SAMPLE_RATE as usize;
pub const CLAP_MAX_FRAMES: usize = (CLAP_MAX_SAMPLES / CLAP_HOP_LENGTH) + 1; // 1001

/// Canonical SigLIP model identifier.
pub const SIGLIP_MODEL: &str = "Xenova/siglip-base-patch16-224";
/// SigLIP embedding dimensionality.
pub const SIGLIP_DIM: usize = 768;
/// SigLIP input image resolution (width and height).
pub const SIGLIP_IMAGE_SIZE: u32 = 224;
/// SigLIP maximum text token length.
pub const SIGLIP_MAX_TOKENS: usize = 64;
/// The token both text halves learned to see past the end of the words.
const PAD_ID: u32 = 1;
/// Maximum keyframes extracted per reference video.
pub const LOOK_KEYFRAMES: usize = 12;
/// Cosine threshold above which two looks are considered the same edit.
pub const SAME_LOOK_THRESHOLD: f32 = 0.93;
/// Mean pairwise cosine above which a reference is effectively a single still frame.
pub const SAME_FRAMES_THRESHOLD: f32 = 0.90;

/// Stored embedding payload matching kino's `{ model, vector }` JSON format.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredEmbedding {
    pub model: String,
    pub vector: String,
}

// ---- Exact Float16 Base64 Vector Codec & Vector Math ----------------------------------------

/// Convert `f32` to IEEE-754 half-precision (`u16` bits).
#[inline]
pub fn f32_to_f16_bits(value: f32) -> u16 {
    let bits = value.to_bits();
    let sign = ((bits >> 16) & 0x8000) as u16;
    let exponent = (((bits >> 23) & 0xff) as i32) - 127 + 15;
    let mantissa = bits & 0x007f_ffff;
    if exponent <= 0 {
        return sign;
    }
    if exponent >= 31 {
        return sign | 0x7c00;
    }
    sign | ((exponent as u16) << 10) | ((mantissa >> 13) as u16)
}

/// Convert IEEE-754 half-precision (`u16` bits) back to `f32`.
#[inline]
pub fn f16_bits_to_f32(half: u16) -> f32 {
    let sign = if (half & 0x8000) != 0 {
        -1.0_f32
    } else {
        1.0_f32
    };
    let exponent = ((half >> 10) & 0x1f) as i32;
    let mantissa = (half & 0x03ff) as f32;
    if exponent == 0 {
        return sign * (2.0_f32.powi(-14)) * (mantissa / 1024.0);
    }
    if exponent == 31 {
        return sign * f32::INFINITY;
    }
    sign * (2.0_f32.powi(exponent - 15)) * (1.0 + mantissa / 1024.0)
}

/// Encode a float vector as base64 little-endian float16.
pub fn encode_vector(vector: &[f32]) -> String {
    let mut bytes = Vec::with_capacity(vector.len() * 2);
    for &value in vector {
        bytes.extend_from_slice(&f32_to_f16_bits(value).to_le_bytes());
    }
    BASE64_STANDARD.encode(&bytes)
}

/// Decode base64 little-endian float16 back into `Vec<f32>`.
pub fn decode_vector(text: &str) -> Result<Vec<f32>, MlError> {
    if text.is_empty() {
        return Err(MlError::InvalidInput("vector string is empty".to_string()));
    }
    let bytes = BASE64_STANDARD
        .decode(text.trim())
        .map_err(|err| MlError::InvalidInput(format!("invalid base64 vector: {err}")))?;
    if bytes.len() < 4 || bytes.len() % 2 != 0 {
        return Err(MlError::InvalidInput(format!(
            "invalid float16 vector byte length: {}",
            bytes.len()
        )));
    }
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for &[lo, hi] in bytes.as_chunks::<2>().0 {
        let half = u16::from_le_bytes([lo, hi]);
        out.push(f16_bits_to_f32(half));
    }
    Ok(out)
}

/// Scale a vector to unit L2 norm (a zero vector remains all zeros).
pub fn l2_normalize(vector: &[f32]) -> Vec<f32> {
    let sum_sq: f64 = vector.iter().map(|&v| (v as f64) * (v as f64)).sum();
    let norm = sum_sq.sqrt();
    if norm == 0.0 || !norm.is_finite() {
        return vec![0.0_f32; vector.len()];
    }
    let inv = (1.0 / norm) as f32;
    vector.iter().map(|&v| v * inv).collect()
}

/// Dot product of two equal-length vectors (uses the shorter length if mismatched).
#[inline]
pub fn dot(a: &[f32], b: &[f32]) -> f32 {
    let mut sum = 0.0_f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        sum += (x as f64) * (y as f64);
    }
    sum as f32
}

/// Cosine similarity between two vectors (`0.0` if either has zero norm).
pub fn cosine_similarity(a: &[f32], b: &[f32]) -> f32 {
    let mut ab = 0.0_f64;
    let mut aa = 0.0_f64;
    let mut bb = 0.0_f64;
    for (&x, &y) in a.iter().zip(b.iter()) {
        let xf = x as f64;
        let yf = y as f64;
        ab += xf * yf;
        aa += xf * xf;
        bb += yf * yf;
    }
    let denom = (aa * bb).sqrt();
    if denom == 0.0 || !denom.is_finite() {
        0.0
    } else {
        (ab / denom) as f32
    }
}

/// Element-wise mean of a slice of vectors (None if empty).
pub fn mean_vector(vectors: &[&[f32]]) -> Option<Vec<f32>> {
    let first = vectors.first()?;
    let dim = first.len();
    let mut sum = vec![0.0_f64; dim];
    for vec in vectors {
        for (acc, &val) in sum.iter_mut().zip(vec.iter()) {
            *acc += val as f64;
        }
    }
    let count = vectors.len() as f64;
    Some(sum.into_iter().map(|v| (v / count) as f32).collect())
}

/// Cosine of `a` and `b` after subtracting `center` from both (plain cosine when `center` is None).
pub fn centered_cosine(a: &[f32], b: &[f32], center: Option<&[f32]>) -> f32 {
    match center {
        None => cosine_similarity(a, b),
        Some(c) => {
            let sa: Vec<f32> = a.iter().zip(c.iter()).map(|(&x, &m)| x - m).collect();
            let sb: Vec<f32> = b.iter().zip(c.iter()).map(|(&x, &m)| x - m).collect();
            cosine_similarity(&sa, &sb)
        }
    }
}

/// Check whether a list of keyframe vectors represents nearly a single static picture.
pub fn same_frames(vectors: &[&[f32]]) -> bool {
    if vectors.len() < 4 {
        return false;
    }
    let mut sum = 0.0_f64;
    let mut pairs = 0usize;
    for i in 0..vectors.len() {
        for j in (i + 1)..vectors.len() {
            sum += dot(vectors[i], vectors[j]) as f64;
            pairs += 1;
        }
    }
    (sum / pairs as f64) as f32 >= SAME_FRAMES_THRESHOLD
}

/// Pick up to `most` evenly spaced shot midpoints from cut times.
pub fn shot_middles(cuts: &[f64], seconds: f64, most: usize) -> Vec<f64> {
    if seconds <= 0.0 || most == 0 {
        return Vec::new();
    }
    let mut edges = Vec::with_capacity(cuts.len() + 2);
    edges.push(0.0);
    for &cut in cuts {
        if cut > 0.0 && cut < seconds {
            edges.push(cut);
        }
    }
    edges.push(seconds);
    let middles: Vec<f64> = edges.windows(2).map(|w| (w[0] + w[1]) * 0.5).collect();
    if middles.len() <= most {
        return middles;
    }
    if most == 1 {
        return vec![middles[0]];
    }
    (0..most)
        .map(|k| {
            let idx = ((k * (middles.len() - 1)) as f64 / (most - 1) as f64).round() as usize;
            middles[idx.min(middles.len() - 1)]
        })
        .collect()
}

// ---- Audio Windowing & CLAP Log-Mel Preprocessing -------------------------------------------

/// Linear resampler from `from_rate` Hz to `to_rate` Hz.
pub fn resample_linear(samples: &[f32], from_rate: u32, to_rate: u32) -> Vec<f32> {
    if samples.is_empty() || from_rate == 0 || to_rate == 0 {
        return Vec::new();
    }
    if from_rate == to_rate {
        return samples.to_vec();
    }
    let out_len = ((samples.len() as u64) * (to_rate as u64) / (from_rate as u64)) as usize;
    let mut out = Vec::with_capacity(out_len);
    let step = from_rate as f64 / to_rate as f64;
    for i in 0..out_len {
        let at = i as f64 * step;
        let left = at.floor() as usize;
        let right = (left + 1).min(samples.len() - 1);
        let frac = (at - left as f64) as f32;
        out.push(samples[left] + (samples[right] - samples[left]) * frac);
    }
    out
}

/// Extract up to 3 windows of 10 seconds at 25%, 50%, 75% of the song, resampled to 48 kHz.
pub fn song_windows(samples: &[f32], sample_rate: u32) -> Vec<Vec<f32>> {
    if samples.is_empty() || sample_rate == 0 {
        return Vec::new();
    }
    let size = CLAP_WINDOW_SECONDS * sample_rate as usize;
    if samples.len() <= size {
        return vec![resample_linear(samples, sample_rate, CLAP_SAMPLE_RATE)];
    }
    [0.25_f64, 0.50, 0.75]
        .iter()
        .map(|&share| {
            let center = (samples.len() as f64 * share - (size as f64) * 0.5).round() as isize;
            let start = center.clamp(0, (samples.len() - size) as isize) as usize;
            resample_linear(&samples[start..start + size], sample_rate, CLAP_SAMPLE_RATE)
        })
        .collect()
}

// CLAP learned on Slaney's mel scale: even steps of 200/3 Hz up to 1 kHz (mel 15), then 27 steps
// for each factor of 6.4.
const MEL_HZ: f64 = 200.0 / 3.0;
const MEL_BEND_HZ: f64 = 1_000.0;
const MEL_BEND: f64 = MEL_BEND_HZ / MEL_HZ;

fn hz_to_mel(hz: f64) -> f64 {
    if hz < MEL_BEND_HZ {
        hz / MEL_HZ
    } else {
        MEL_BEND + (hz / MEL_BEND_HZ).ln() * 27.0 / 6.4_f64.ln()
    }
}

fn mel_to_hz(mel: f64) -> f64 {
    if mel < MEL_BEND {
        mel * MEL_HZ
    } else {
        MEL_BEND_HZ * ((mel - MEL_BEND) * 6.4_f64.ln() / 27.0).exp()
    }
}

/// Build a Slaney mel filterbank matrix of shape `[n_mels][n_fft / 2 + 1]`.
fn build_mel_filterbank(
    sample_rate: u32,
    n_fft: usize,
    n_mels: usize,
    fmin: f64,
    fmax: f64,
) -> Vec<Vec<f64>> {
    let n_freqs = n_fft / 2 + 1;
    let mel_min = hz_to_mel(fmin);
    let mel_max = hz_to_mel(fmax);
    let mut mel_points = Vec::with_capacity(n_mels + 2);
    for i in 0..(n_mels + 2) {
        let mel = mel_min + (mel_max - mel_min) * (i as f64) / ((n_mels + 1) as f64);
        mel_points.push(mel_to_hz(mel));
    }

    let fft_freqs: Vec<f64> = (0..n_freqs)
        .map(|k| (k as f64) * (sample_rate as f64) / (n_fft as f64))
        .collect();

    let mut bank = vec![vec![0.0_f64; n_freqs]; n_mels];
    for m in 0..n_mels {
        let left = mel_points[m];
        let center = mel_points[m + 1];
        let right = mel_points[m + 2];
        let lower_slope = (center - left).max(1e-12);
        let upper_slope = (right - center).max(1e-12);
        // Slaney area normalization matches librosa/transformers ClapFeatureExtractor.
        let enorm = 2.0 / (right - left).max(1e-12);
        for (k, &freq) in fft_freqs.iter().enumerate() {
            let weight = if freq >= left && freq <= center {
                (freq - left) / lower_slope
            } else if freq > center && freq <= right {
                (right - freq) / upper_slope
            } else {
                0.0
            };
            bank[m][k] = weight * enorm;
        }
    }
    bank
}

/// Compute CLAP log-mel spectrogram features of shape `[1, 1, CLAP_MAX_FRAMES, CLAP_N_MELS]`
/// flattened in row-major order, matching `Xenova/clap-htsat-unfused` (`ClapFeatureExtractor`).
///
/// Audio shorter than 10 seconds (480,000 samples at 48 kHz) is repeat-padded to 10 s;
/// longer audio is truncated to 10 s.
pub fn clap_log_mel_spectrogram(samples_48khz: &[f32]) -> Vec<f32> {
    let mut padded = vec![0.0_f32; CLAP_MAX_SAMPLES];
    if !samples_48khz.is_empty() {
        if samples_48khz.len() >= CLAP_MAX_SAMPLES {
            padded.copy_from_slice(&samples_48khz[..CLAP_MAX_SAMPLES]);
        } else {
            // Repeat-pad (matching CLAP `padding="repeatpad"`), then zero-pad remainder.
            let mut pos = 0usize;
            while pos + samples_48khz.len() <= CLAP_MAX_SAMPLES {
                padded[pos..pos + samples_48khz.len()].copy_from_slice(samples_48khz);
                pos += samples_48khz.len();
            }
        }
    }

    // Center-pad by n_fft / 2 on both sides, mirrored (librosa / transformers STFT center=True).
    let pad = CLAP_N_FFT / 2;
    let last = padded.len() - 1;
    let signal: Vec<f64> = (0..padded.len() + 2 * pad)
        .map(|i| {
            let at = i.abs_diff(pad);
            f64::from(padded[if at > last { 2 * last - at } else { at }])
        })
        .collect();

    // Periodic Hann window.
    let window: Vec<f64> = (0..CLAP_N_FFT)
        .map(|i| 0.5 * (1.0 - (2.0 * std::f64::consts::PI * i as f64 / CLAP_N_FFT as f64).cos()))
        .collect();

    let mel_bank = build_mel_filterbank(
        CLAP_SAMPLE_RATE,
        CLAP_N_FFT,
        CLAP_N_MELS,
        CLAP_FMIN_HZ,
        CLAP_FMAX_HZ,
    );

    let n_freqs = CLAP_N_FFT / 2 + 1;
    let mut re = vec![0.0_f64; CLAP_N_FFT];
    let mut im = vec![0.0_f64; CLAP_N_FFT];
    let mut power = vec![0.0_f64; n_freqs];
    let mut out = vec![0.0_f32; CLAP_MAX_FRAMES * CLAP_N_MELS];

    for frame in 0..CLAP_MAX_FRAMES {
        let offset = frame * CLAP_HOP_LENGTH;
        for i in 0..CLAP_N_FFT {
            let sample = signal.get(offset + i).copied().unwrap_or(0.0);
            re[i] = sample * window[i];
            im[i] = 0.0;
        }
        fft_in_place(&mut re, &mut im, false);
        for k in 0..n_freqs {
            power[k] = re[k] * re[k] + im[k] * im[k];
        }
        let row = &mut out[frame * CLAP_N_MELS..(frame + 1) * CLAP_N_MELS];
        for (m, filter) in mel_bank.iter().enumerate() {
            let mut energy = 0.0_f64;
            for (k, &w) in filter.iter().enumerate() {
                energy += w * power[k];
            }
            // Power-to-dB (`10 * log10(max(energy, 1e-10))`).
            row[m] = (10.0 * energy.max(1e-10).log10()) as f32;
        }
    }

    out
}

// ---- SigLIP Image Preprocessing (`image 0.25`) ----------------------------------------------

/// Preprocess an image for `Xenova/siglip-base-patch16-224`:
/// - Resize to 224x224 (bilinear / `FilterType::Triangle`)
/// - Convert to RGB8
/// - Rescale `0..=255` to `[0.0, 1.0]` and normalize `(x - 0.5) / 0.5` -> `[-1.0, 1.0]`
/// - Return CHW planar float tensor of length `3 * 224 * 224`.
pub fn preprocess_siglip_image(img: &DynamicImage) -> Vec<f32> {
    let resized = img
        .resize_exact(SIGLIP_IMAGE_SIZE, SIGLIP_IMAGE_SIZE, FilterType::Triangle)
        .to_rgb8();
    let plane = (SIGLIP_IMAGE_SIZE * SIGLIP_IMAGE_SIZE) as usize;
    let mut tensor = vec![0.0_f32; 3 * plane];
    let (r_plane, gb_planes) = tensor.split_at_mut(plane);
    let (g_plane, b_plane) = gb_planes.split_at_mut(plane);

    for (idx, pixel) in resized.pixels().enumerate() {
        let [r, g, b] = pixel.0;
        r_plane[idx] = (r as f32 / 255.0 - 0.5) / 0.5;
        g_plane[idx] = (g as f32 / 255.0 - 0.5) / 0.5;
        b_plane[idx] = (b as f32 / 255.0 - 0.5) / 0.5;
    }
    tensor
}

/// Load an image file from disk and preprocess it for SigLIP (`[3, 224, 224]`).
pub fn preprocess_siglip_image_file(path: &Path) -> Result<Vec<f32>, MlError> {
    let img = image::open(path)?;
    Ok(preprocess_siglip_image(&img))
}

// ---- ONNX + Tokenizer Wrappers: CLAP & SigLIP -----------------------------------------------

/// Model file layout for `Xenova/clap-htsat-unfused` inside a local HuggingFace cache folder.
#[derive(Debug, Clone)]
pub struct ClapModelPaths {
    pub audio_model: PathBuf,
    pub text_model: PathBuf,
    pub tokenizer: PathBuf,
}

impl ClapModelPaths {
    /// Resolve standard `Xenova/clap-htsat-unfused` file locations under `model_root`
    /// (typically `<model_dir>/hf/Xenova/clap-htsat-unfused`).
    pub fn from_dir(model_root: &Path) -> Self {
        let onnx_dir = model_root.join("onnx");
        let audio_model = first_existing(
            &[
                onnx_dir.join("audio_model.onnx"),
                onnx_dir.join("audio_model_fp16.onnx"),
                onnx_dir.join("audio_model_quantized.onnx"),
                model_root.join("audio_model.onnx"),
            ],
            onnx_dir.join("audio_model.onnx"),
        );
        let text_model = first_existing(
            &[
                onnx_dir.join("text_model.onnx"),
                onnx_dir.join("text_model_fp16.onnx"),
                onnx_dir.join("text_model_quantized.onnx"),
                model_root.join("text_model.onnx"),
            ],
            onnx_dir.join("text_model.onnx"),
        );
        let tokenizer = model_root.join("tokenizer.json");
        Self {
            audio_model,
            text_model,
            tokenizer,
        }
    }
}

/// Lazy `ort 2.0` + `tokenizers 0.22` embedder for `Xenova/clap-htsat-unfused`.
pub struct ClapEmbedder {
    onnx: OnnxRuntimeManager,
    config: OnnxSessionConfig,
    paths: ClapModelPaths,
    audio_session: Option<Session>,
    text_session: Option<Session>,
    tokenizer: Option<Tokenizer>,
}

impl ClapEmbedder {
    /// Runs on the CPU: CoreML is no faster for this model (1.4 to 1.6 s a sound
    /// either way) and prints "Context leak detected" lines into the caller's stderr.
    pub fn new(onnx: OnnxRuntimeManager, paths: ClapModelPaths) -> Self {
        let config = onnx.default_config().clone().with_coreml(false);
        Self {
            onnx,
            config,
            paths,
            audio_session: None,
            text_session: None,
            tokenizer: None,
        }
    }

    pub fn with_session_config(mut self, config: OnnxSessionConfig) -> Self {
        self.config = config;
        self
    }

    pub fn paths(&self) -> &ClapModelPaths {
        &self.paths
    }

    pub fn is_audio_ready(&self) -> bool {
        self.paths.audio_model.is_file()
    }

    pub fn is_text_ready(&self) -> bool {
        self.paths.text_model.is_file() && self.paths.tokenizer.is_file()
    }

    fn ensure_audio(&mut self) -> Result<&mut Session, MlError> {
        if self.audio_session.is_none() {
            let session = self
                .onnx
                .load_session(&self.paths.audio_model, Some(&self.config))?;
            self.audio_session = Some(session);
        }
        Ok(self.audio_session.as_mut().expect("audio session loaded"))
    }

    fn ensure_text(&mut self) -> Result<(&mut Session, &Tokenizer), MlError> {
        if self.tokenizer.is_none() {
            if !self.paths.tokenizer.is_file() {
                return Err(MlError::ModelUnavailable(format!(
                    "CLAP tokenizer not found at {}",
                    self.paths.tokenizer.display()
                )));
            }
            let mut tokenizer = Tokenizer::from_file(&self.paths.tokenizer)
                .map_err(|err| MlError::Ml(format!("Failed to load CLAP tokenizer: {err}")))?;
            tokenizer.with_padding(Some(PaddingParams {
                strategy: PaddingStrategy::BatchLongest,
                direction: PaddingDirection::Right,
                pad_id: PAD_ID,
                pad_token: "<pad>".into(),
                ..Default::default()
            }));
            let _ = tokenizer.with_truncation(Some(TruncationParams {
                max_length: 512,
                ..Default::default()
            }));
            self.tokenizer = Some(tokenizer);
        }
        if self.text_session.is_none() {
            let session = self
                .onnx
                .load_session(&self.paths.text_model, Some(&self.config))?;
            self.text_session = Some(session);
        }
        Ok((
            self.text_session.as_mut().expect("text session loaded"),
            self.tokenizer.as_ref().expect("tokenizer loaded"),
        ))
    }

    /// Embed a mono song into a 512-d L2-normalized CLAP vector (averaging 3 10-second windows).
    pub fn embed_audio(&mut self, samples: &[f32], sample_rate: u32) -> Result<Vec<f32>, MlError> {
        let windows = song_windows(samples, sample_rate);
        if windows.is_empty() {
            return Err(MlError::InvalidInput("audio buffer is empty".to_string()));
        }

        let session = self.ensure_audio()?;
        let needs_is_longer = session
            .inputs()
            .iter()
            .any(|input| input.name() == "is_longer");
        let feature_input_name = session
            .inputs()
            .first()
            .map(|i| i.name().to_string())
            .unwrap_or_else(|| "input_features".to_string());

        let mut accum = vec![0.0_f64; CLAP_DIM];
        for window in &windows {
            let mel = clap_log_mel_spectrogram(window);
            let mel_tensor = TensorRef::from_array_view((
                [1usize, 1, CLAP_MAX_FRAMES, CLAP_N_MELS],
                mel.as_slice(),
            ))
            .map_err(|err| MlError::Ml(format!("Failed to create CLAP mel tensor: {err}")))?;

            let outputs = if needs_is_longer {
                let is_longer = [false];
                let longer_tensor = TensorRef::from_array_view(([1usize, 1], is_longer.as_slice()))
                    .map_err(|err| {
                        MlError::Ml(format!("Failed to create is_longer tensor: {err}"))
                    })?;
                session
                    .run(ort::inputs![
                        feature_input_name.as_str() => mel_tensor,
                        "is_longer" => longer_tensor,
                    ])
                    .map_err(|err| MlError::Ml(format!("CLAP audio inference failed: {err}")))?
            } else {
                session
                    .run(ort::inputs![feature_input_name.as_str() => mel_tensor])
                    .map_err(|err| MlError::Ml(format!("CLAP audio inference failed: {err}")))?
            };

            let out_val = outputs.get("audio_embeds").unwrap_or(&outputs[0]);
            let (_, data) = out_val.try_extract_tensor::<f32>().map_err(|err| {
                MlError::Ml(format!("Failed to extract CLAP audio_embeds: {err}"))
            })?;
            if data.len() < CLAP_DIM {
                return Err(MlError::Ml(format!(
                    "CLAP audio output has {} floats, expected at least {CLAP_DIM}",
                    data.len()
                )));
            }
            let norm = l2_normalize(&data[..CLAP_DIM]);
            for (acc, &v) in accum.iter_mut().zip(norm.iter()) {
                *acc += v as f64;
            }
        }

        let mean: Vec<f32> = accum.into_iter().map(|v| v as f32).collect();
        Ok(l2_normalize(&mean))
    }

    /// Embed a song and serialize it into kino's `{ model, vector }` float16 base64 payload.
    pub fn embed_audio_stored(
        &mut self,
        samples: &[f32],
        sample_rate: u32,
    ) -> Result<StoredEmbedding, MlError> {
        let vec = self.embed_audio(samples, sample_rate)?;
        Ok(StoredEmbedding {
            model: CLAP_MODEL.to_string(),
            vector: encode_vector(&vec),
        })
    }

    /// Embed text prompts into 512-d L2-normalized CLAP vectors.
    pub fn embed_texts(&mut self, prompts: &[&str]) -> Result<Vec<Vec<f32>>, MlError> {
        if prompts.is_empty() {
            return Ok(Vec::new());
        }
        let (session, _) = self.ensure_text()?;
        let masked = session
            .inputs()
            .iter()
            .any(|i| i.name() == "attention_mask");
        // Without a mask the model hears the padding too, so words run alone, with none.
        if !masked && prompts.len() > 1 {
            let mut all = Vec::with_capacity(prompts.len());
            for prompt in prompts {
                all.extend(self.embed_texts(&[prompt])?);
            }
            return Ok(all);
        }
        let (session, tokenizer) = self.ensure_text()?;
        let encodings = tokenizer
            .encode_batch(prompts.to_vec(), true)
            .map_err(|err| MlError::Ml(format!("CLAP tokenization failed: {err}")))?;
        let batch = encodings.len();
        let seq_len = encodings.first().map(|e| e.len()).unwrap_or(0);
        if seq_len == 0 {
            return Err(MlError::InvalidInput(
                "tokenized sequence is empty".to_string(),
            ));
        }

        let mut input_ids = Vec::with_capacity(batch * seq_len);
        let mut attention_mask = Vec::with_capacity(batch * seq_len);
        for enc in &encodings {
            input_ids.extend(enc.get_ids().iter().map(|&id| id as i64));
            attention_mask.extend(enc.get_attention_mask().iter().map(|&m| m as i64));
        }

        let ids_tensor = TensorRef::from_array_view(([batch, seq_len], input_ids.as_slice()))
            .map_err(|err| MlError::Ml(format!("Failed to build CLAP input_ids: {err}")))?;
        let mask_tensor = TensorRef::from_array_view(([batch, seq_len], attention_mask.as_slice()))
            .map_err(|err| MlError::Ml(format!("Failed to build CLAP attention_mask: {err}")))?;

        let needs_mask = session
            .inputs()
            .iter()
            .any(|i| i.name() == "attention_mask");

        let outputs = if needs_mask {
            session
                .run(ort::inputs![
                    "input_ids" => ids_tensor,
                    "attention_mask" => mask_tensor,
                ])
                .map_err(|err| MlError::Ml(format!("CLAP text inference failed: {err}")))?
        } else {
            session
                .run(ort::inputs!["input_ids" => ids_tensor])
                .map_err(|err| MlError::Ml(format!("CLAP text inference failed: {err}")))?
        };

        let out_val = outputs.get("text_embeds").unwrap_or(&outputs[0]);
        let (_, data) = out_val
            .try_extract_tensor::<f32>()
            .map_err(|err| MlError::Ml(format!("Failed to extract CLAP text_embeds: {err}")))?;
        if data.len() < batch * CLAP_DIM {
            return Err(MlError::Ml(format!(
                "CLAP text output has {} floats, expected {}",
                data.len(),
                batch * CLAP_DIM
            )));
        }

        Ok((0..batch)
            .map(|k| l2_normalize(&data[k * CLAP_DIM..(k + 1) * CLAP_DIM]))
            .collect())
    }
}

/// Model file layout for `Xenova/siglip-base-patch16-224` inside a local HuggingFace cache folder.
#[derive(Debug, Clone)]
pub struct SiglipModelPaths {
    pub vision_model: PathBuf,
    pub text_model: PathBuf,
    pub tokenizer: PathBuf,
}

impl SiglipModelPaths {
    /// Resolve standard `Xenova/siglip-base-patch16-224` file locations under `model_root`
    /// (prefers quantized q8, falling back to fp32).
    pub fn from_dir(model_root: &Path) -> Self {
        let onnx_dir = model_root.join("onnx");
        let vision_model = first_existing(
            &[
                onnx_dir.join("vision_model_quantized.onnx"),
                onnx_dir.join("vision_model_uint8.onnx"),
                onnx_dir.join("vision_model.onnx"),
                model_root.join("vision_model.onnx"),
            ],
            onnx_dir.join("vision_model_quantized.onnx"),
        );
        let text_model = first_existing(
            &[
                onnx_dir.join("text_model_quantized.onnx"),
                onnx_dir.join("text_model_uint8.onnx"),
                onnx_dir.join("text_model.onnx"),
                model_root.join("text_model.onnx"),
            ],
            onnx_dir.join("text_model_quantized.onnx"),
        );
        let tokenizer = model_root.join("tokenizer.json");
        Self {
            vision_model,
            text_model,
            tokenizer,
        }
    }

    /// Discover locally installed `Xenova/siglip-base-patch16-224` weights without network calls.
    ///
    /// Checks `KINO_SIGLIP_DIR` (`"none"` disables discovery), `$HF_HOME/hub/...`, and
    /// `~/.cache/huggingface/hub/...`. Returns `Some` only when a vision ONNX file exists locally.
    pub fn discover_local() -> Option<Self> {
        Self::discover_local_from(
            std::env::var("KINO_SIGLIP_DIR").ok().as_deref(),
            std::env::var("HF_HOME").ok().as_deref(),
            std::env::var("HOME").ok().as_deref(),
        )
    }

    /// Pure local filesystem discovery helper parameterized by env values for race-free testing.
    pub fn discover_local_from(
        kino_siglip_dir: Option<&str>,
        hf_home: Option<&str>,
        home: Option<&str>,
    ) -> Option<Self> {
        if let Some(raw) = kino_siglip_dir {
            let trimmed = raw.trim();
            if trimmed.eq_ignore_ascii_case("none") || trimmed.is_empty() {
                return None;
            }
            let paths = Self::from_dir(Path::new(trimmed));
            return paths.vision_model.is_file().then_some(paths);
        }

        let mut hub_roots = Vec::new();
        if let Some(raw) = hf_home {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                hub_roots.push(PathBuf::from(trimmed).join("hub"));
            }
        }
        if let Some(raw) = home {
            let trimmed = raw.trim();
            if !trimmed.is_empty() {
                hub_roots.push(PathBuf::from(trimmed).join(".cache/huggingface/hub"));
            }
        }

        let repo_dir = "models--Xenova--siglip-base-patch16-224";
        for hub in hub_roots {
            let snapshots = hub.join(repo_dir).join("snapshots");
            let Ok(entries) = std::fs::read_dir(snapshots) else {
                continue;
            };
            let mut dirs: Vec<PathBuf> = entries
                .flatten()
                .map(|e| e.path())
                .filter(|p| p.is_dir())
                .collect();
            dirs.sort();
            for dir in dirs.into_iter().rev() {
                let paths = Self::from_dir(&dir);
                if paths.vision_model.is_file() {
                    return Some(paths);
                }
            }
        }
        None
    }
}

/// Lazy `ort 2.0` + `tokenizers 0.22` embedder for `Xenova/siglip-base-patch16-224`.
pub struct SiglipEmbedder {
    onnx: OnnxRuntimeManager,
    config: OnnxSessionConfig,
    paths: SiglipModelPaths,
    vision_session: Option<Session>,
    text_session: Option<Session>,
    tokenizer: Option<Tokenizer>,
}

impl SiglipEmbedder {
    pub fn new(onnx: OnnxRuntimeManager, paths: SiglipModelPaths) -> Self {
        let config = onnx.default_config().clone();
        Self {
            onnx,
            config,
            paths,
            vision_session: None,
            text_session: None,
            tokenizer: None,
        }
    }

    pub fn with_session_config(mut self, config: OnnxSessionConfig) -> Self {
        self.config = config;
        self
    }

    pub fn paths(&self) -> &SiglipModelPaths {
        &self.paths
    }

    pub fn is_vision_ready(&self) -> bool {
        self.paths.vision_model.is_file()
    }

    pub fn is_text_ready(&self) -> bool {
        self.paths.text_model.is_file() && self.paths.tokenizer.is_file()
    }

    fn ensure_vision(&mut self) -> Result<&mut Session, MlError> {
        if self.vision_session.is_none() {
            let session = self
                .onnx
                .load_session(&self.paths.vision_model, Some(&self.config))?;
            self.vision_session = Some(session);
        }
        Ok(self.vision_session.as_mut().expect("vision session loaded"))
    }

    fn ensure_text(&mut self) -> Result<(&mut Session, &Tokenizer), MlError> {
        if self.tokenizer.is_none() {
            if !self.paths.tokenizer.is_file() {
                return Err(MlError::ModelUnavailable(format!(
                    "SigLIP tokenizer not found at {}",
                    self.paths.tokenizer.display()
                )));
            }
            let mut tokenizer = Tokenizer::from_file(&self.paths.tokenizer)
                .map_err(|err| MlError::Ml(format!("Failed to load SigLIP tokenizer: {err}")))?;
            // SigLIP uses fixed max_length=64 padding, with its end token.
            tokenizer.with_padding(Some(PaddingParams {
                strategy: PaddingStrategy::Fixed(SIGLIP_MAX_TOKENS),
                direction: PaddingDirection::Right,
                pad_id: PAD_ID,
                pad_token: "</s>".into(),
                ..Default::default()
            }));
            let _ = tokenizer.with_truncation(Some(TruncationParams {
                max_length: SIGLIP_MAX_TOKENS,
                ..Default::default()
            }));
            self.tokenizer = Some(tokenizer);
        }
        if self.text_session.is_none() {
            let session = self
                .onnx
                .load_session(&self.paths.text_model, Some(&self.config))?;
            self.text_session = Some(session);
        }
        Ok((
            self.text_session.as_mut().expect("text session loaded"),
            self.tokenizer.as_ref().expect("tokenizer loaded"),
        ))
    }

    /// Embed a batch of decoded images (4 at a time to bound peak memory).
    pub fn embed_images(&mut self, images: &[DynamicImage]) -> Result<Vec<Vec<f32>>, MlError> {
        if images.is_empty() {
            return Ok(Vec::new());
        }
        let session = self.ensure_vision()?;
        let input_name = session
            .inputs()
            .first()
            .map(|i| i.name().to_string())
            .unwrap_or_else(|| "pixel_values".to_string());

        let mut results = Vec::with_capacity(images.len());
        let side = SIGLIP_IMAGE_SIZE as usize;

        for batch in images.chunks(4) {
            let b = batch.len();
            let mut flat = Vec::with_capacity(b * 3 * side * side);
            for img in batch {
                flat.extend_from_slice(&preprocess_siglip_image(img));
            }
            let tensor = TensorRef::from_array_view(([b, 3, side, side], flat.as_slice()))
                .map_err(|err| {
                    MlError::Ml(format!("Failed to build SigLIP pixel_values: {err}"))
                })?;

            let outputs = session
                .run(ort::inputs![input_name.as_str() => tensor])
                .map_err(|err| MlError::Ml(format!("SigLIP vision inference failed: {err}")))?;

            let out_val = outputs
                .get("pooler_output")
                .or_else(|| outputs.get("image_embeds"))
                .unwrap_or(&outputs[0]);
            let (_, data) = out_val.try_extract_tensor::<f32>().map_err(|err| {
                MlError::Ml(format!("Failed to extract SigLIP pooler_output: {err}"))
            })?;
            if data.len() < b * SIGLIP_DIM {
                return Err(MlError::Ml(format!(
                    "SigLIP vision output has {} floats, expected {}",
                    data.len(),
                    b * SIGLIP_DIM
                )));
            }
            for k in 0..b {
                results.push(l2_normalize(&data[k * SIGLIP_DIM..(k + 1) * SIGLIP_DIM]));
            }
        }
        Ok(results)
    }

    /// Embed a single image into a 768-d L2-normalized SigLIP vector.
    pub fn embed_image(&mut self, image: &DynamicImage) -> Result<Vec<f32>, MlError> {
        let mut batch = self.embed_images(std::slice::from_ref(image))?;
        batch
            .pop()
            .ok_or_else(|| MlError::Ml("SigLIP vision returned no vector".to_string()))
    }

    /// Load and embed image files from disk.
    pub fn embed_image_files(&mut self, paths: &[&Path]) -> Result<Vec<Vec<f32>>, MlError> {
        let mut imgs = Vec::with_capacity(paths.len());
        for path in paths {
            imgs.push(image::open(path)?);
        }
        self.embed_images(&imgs)
    }

    /// Embed text prompts into 768-d L2-normalized SigLIP vectors (lowercased, padded to 64 tokens).
    pub fn embed_texts(&mut self, prompts: &[&str]) -> Result<Vec<Vec<f32>>, MlError> {
        if prompts.is_empty() {
            return Ok(Vec::new());
        }
        let (session, tokenizer) = self.ensure_text()?;
        let lowered: Vec<String> = prompts.iter().map(|p| p.to_lowercase()).collect();
        let encodings = tokenizer
            .encode_batch(lowered, true)
            .map_err(|err| MlError::Ml(format!("SigLIP tokenization failed: {err}")))?;
        let batch = encodings.len();
        let seq_len = encodings.first().map(|e| e.len()).unwrap_or(0);
        if seq_len == 0 {
            return Err(MlError::InvalidInput(
                "tokenized sequence is empty".to_string(),
            ));
        }

        let mut input_ids = Vec::with_capacity(batch * seq_len);
        let mut attention_mask = Vec::with_capacity(batch * seq_len);
        for enc in &encodings {
            input_ids.extend(enc.get_ids().iter().map(|&id| id as i64));
            attention_mask.extend(enc.get_attention_mask().iter().map(|&m| m as i64));
        }

        let ids_tensor = TensorRef::from_array_view(([batch, seq_len], input_ids.as_slice()))
            .map_err(|err| MlError::Ml(format!("Failed to build SigLIP input_ids: {err}")))?;

        let needs_mask = session
            .inputs()
            .iter()
            .any(|i| i.name() == "attention_mask");

        let outputs = if needs_mask {
            let mask_tensor =
                TensorRef::from_array_view(([batch, seq_len], attention_mask.as_slice())).map_err(
                    |err| MlError::Ml(format!("Failed to build SigLIP attention_mask: {err}")),
                )?;
            session
                .run(ort::inputs![
                    "input_ids" => ids_tensor,
                    "attention_mask" => mask_tensor,
                ])
                .map_err(|err| MlError::Ml(format!("SigLIP text inference failed: {err}")))?
        } else {
            session
                .run(ort::inputs!["input_ids" => ids_tensor])
                .map_err(|err| MlError::Ml(format!("SigLIP text inference failed: {err}")))?
        };

        let out_val = outputs
            .get("pooler_output")
            .or_else(|| outputs.get("text_embeds"))
            .unwrap_or(&outputs[0]);
        let (_, data) = out_val.try_extract_tensor::<f32>().map_err(|err| {
            MlError::Ml(format!(
                "Failed to extract SigLIP text pooler_output: {err}"
            ))
        })?;
        if data.len() < batch * SIGLIP_DIM {
            return Err(MlError::Ml(format!(
                "SigLIP text output has {} floats, expected {}",
                data.len(),
                batch * SIGLIP_DIM
            )));
        }

        Ok((0..batch)
            .map(|k| l2_normalize(&data[k * SIGLIP_DIM..(k + 1) * SIGLIP_DIM]))
            .collect())
    }
}

fn first_existing(candidates: &[PathBuf], fallback: PathBuf) -> PathBuf {
    candidates
        .iter()
        .find(|p| p.is_file())
        .cloned()
        .unwrap_or(fallback)
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage};

    #[test]
    fn float16_base64_round_trip_matches_js_codec() {
        let sample: Vec<f32> = (0..512).map(|i| ((i as f32) * 0.17).sin() * 0.25).collect();
        let normed = l2_normalize(&sample);
        let encoded = encode_vector(&normed);
        let decoded = decode_vector(&encoded).unwrap();
        assert_eq!(decoded.len(), normed.len());

        // Cosine similarity between original f32 and f16 round-tripped vector should be > 0.9999.
        let cos = cosine_similarity(&normed, &decoded);
        assert!(cos > 0.9999, "cosine after float16 round-trip was {cos}");

        // Re-encoding a decoded f16 vector must produce bit-identical base64!
        let reencoded = encode_vector(&decoded);
        assert_eq!(reencoded, encoded);
    }

    #[test]
    fn song_windows_and_resampling_match_music_embed_spec() {
        // Short clip (< 10 s at 24 kHz) produces 1 window resampled to 48 kHz.
        let short = vec![0.25_f32; 24_000 * 4];
        let short_wins = song_windows(&short, 24_000);
        assert_eq!(short_wins.len(), 1);
        assert_eq!(short_wins[0].len(), 48_000 * 4);

        // Long clip (30 s at 48 kHz) produces 3 windows of 10 s each.
        let long = vec![0.1_f32; 48_000 * 30];
        let long_wins = song_windows(&long, 48_000);
        assert_eq!(long_wins.len(), 3);
        for win in &long_wins {
            assert_eq!(win.len(), 48_000 * 10);
        }
    }

    #[test]
    fn clap_log_mel_spectrogram_produces_expected_shape_and_finite_values() {
        // 1 s 440 Hz tone at 48 kHz.
        let tone: Vec<f32> = (0..CLAP_SAMPLE_RATE as usize)
            .map(|i| {
                (2.0 * std::f32::consts::PI * 440.0 * i as f32 / CLAP_SAMPLE_RATE as f32).sin()
                    * 0.5
            })
            .collect();
        let mel = clap_log_mel_spectrogram(&tone);
        assert_eq!(mel.len(), CLAP_MAX_FRAMES * CLAP_N_MELS);
        assert!(mel.iter().all(|v| v.is_finite()));
        let min = mel.iter().copied().fold(f32::INFINITY, f32::min);
        let max = mel.iter().copied().fold(f32::NEG_INFINITY, f32::max);
        assert!(
            max > min + 10.0,
            "expected tonal spectral contrast: min={min}, max={max}"
        );
        // The loudest of the 64 bands for 440 Hz: 6 on Slaney's scale (it would be 8 on the HTK one).
        let row = &mel[500 * CLAP_N_MELS..501 * CLAP_N_MELS];
        let loudest = (0..CLAP_N_MELS).max_by(|&a, &b| row[a].total_cmp(&row[b]));
        assert_eq!(loudest, Some(6));
    }

    #[test]
    fn siglip_image_preprocessing_produces_normalized_chw_tensor() {
        let mut img = RgbImage::new(64, 32);
        for pixel in img.pixels_mut() {
            *pixel = Rgb([255, 128, 0]);
        }
        let tensor = preprocess_siglip_image(&DynamicImage::ImageRgb8(img));
        let plane = (SIGLIP_IMAGE_SIZE * SIGLIP_IMAGE_SIZE) as usize;
        assert_eq!(tensor.len(), 3 * plane);
        // Red channel ~ +1.0, Green ~ 0.004, Blue ~ -1.0
        assert!((tensor[0] - 1.0).abs() < 1e-3);
        assert!(tensor[plane].abs() < 0.02);
        assert!((tensor[2 * plane] + 1.0).abs() < 1e-3);
    }

    #[test]
    fn shot_middles_and_centered_cosine_behave_as_expected() {
        let middles = shot_middles(&[2.0, 5.0, 9.0], 12.0, 12);
        assert_eq!(middles, vec![1.0, 3.5, 7.0, 10.5]);
        let capped = shot_middles(&[1.0, 2.0, 3.0, 4.0, 5.0], 6.0, 3);
        assert_eq!(capped.len(), 3);

        let a = vec![1.0, 0.0, 0.0];
        let b = vec![0.0, 1.0, 0.0];
        assert!(centered_cosine(&a, &b, None).abs() < 1e-6);
        let center = vec![0.5, 0.5, 0.0];
        assert!((centered_cosine(&a, &b, Some(&center)) + 1.0).abs() < 1e-6);
    }

    #[test]
    fn embedders_report_honest_missing_model_errors_offline() {
        let onnx = OnnxRuntimeManager::new();
        let mut clap = ClapEmbedder::new(
            onnx.clone(),
            ClapModelPaths::from_dir(Path::new("/nonexistent/clap")),
        );
        assert!(!clap.config.use_coreml, "it prints into the answer");
        assert!(!clap.is_audio_ready());
        assert!(!clap.is_text_ready());
        let err = clap.embed_texts(&["upbeat synth"]).unwrap_err();
        assert!(matches!(err, MlError::ModelUnavailable(_)));

        let mut siglip = SiglipEmbedder::new(
            onnx,
            SiglipModelPaths::from_dir(Path::new("/nonexistent/siglip")),
        );
        assert!(!siglip.is_vision_ready());
        assert!(!siglip.is_text_ready());
        let err = siglip.embed_texts(&["skateboarder"]).unwrap_err();
        assert!(matches!(err, MlError::ModelUnavailable(_)));

        assert!(SiglipModelPaths::discover_local_from(Some("none"), None, None).is_none());
        assert!(
            SiglipModelPaths::discover_local_from(Some("/nonexistent/siglip"), None, None)
                .is_none()
        );
        assert!(
            SiglipModelPaths::discover_local_from(None, Some("/nonexistent/hf"), None).is_none()
        );
    }
}
