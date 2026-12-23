//! Sample-accurate real-time and offline multi-track DSP mixer.
//!
//! Evaluates `kino_anim` `volume_at` (equal-power fades), `lowpass_at` / `highpass_at`
//! (`log2(Hz)` smooth biquad IIR filters with zipper-free coefficient ramping), `mediaSpeed`,
//! `mediaReverse`, `mediaStart`, `mediaOffset`, `playbackWindows`, voice cleanup/leveling/lift,
//! stereo panning, gentle bus compression, and a 4x oversampled brickwall true-peak limiter.
//!
//! Equal-power fade curves are ported from ArtCraft SoundCraft
//! (`soundcraft/crates/model/src/clip.rs`: `FadeShape::gain`, `Fade::gain`), and the voice cleanup
//! chain is ported from ArtCraft FilmCraft (`filmcraft/crates/project/src/essential.rs`:
//! `EssentialSound::effects`, `EQ_PRESETS`, `rumble_cutoff`), <https://github.com/storytold>,
//! MIT OR Apache-2.0, Copyright (c) the ArtCraft authors (`assets/licenses/artcraft-LICENSE-MIT.txt`).

use std::collections::VecDeque;
use std::f64::consts::{FRAC_PI_2, PI, SQRT_2};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use kino_anim::{
    MAX_VOLUME, MediaClock, MediaPlaybackRange, animates_highpass, animates_lowpass,
    animates_speed, animates_volume, constant_speed, highpass_at, is_remapped, is_reversed,
    lowpass_at, volume_at,
};
use kino_audio_plan::{audible_ranges, audio_playback_range};
use kino_schema::{AudioFxRack, Layer, LayerType, MediaPitch, ParametricEq4, Scene, StemMixSpec};

use crate::decode::{ClipSound, DecodedClipCache, StereoAudio};
use crate::fx::{ParametricEq4Processor, TrackFxRack, WsolaTimeStretch};
use crate::{AudioError, OUTPUT_SAMPLE_RATE, TRUE_PEAK_TARGET_DBTP};

/// The scene's layers that make sound, with when each one plays.
pub fn sounding_layers(scene: &Scene) -> Vec<(&Layer, Vec<MediaPlaybackRange>)> {
    let seconds = scene.duration.max(0.0);
    scene
        .layers
        .iter()
        .filter(|layer| layer.visible && !layer.src.is_empty())
        .map(|layer| {
            let ranges = match layer.layer_type {
                LayerType::Video => audible_ranges(&scene.layers, layer, seconds),
                LayerType::Audio => audio_playback_range(layer, seconds).into_iter().collect(),
                _ => Vec::new(),
            };
            (layer, ranges)
        })
        .filter(|(_, ranges)| !ranges.is_empty())
        .collect()
}

/// Automatic equal-power micro-fade duration applied to raw audio cut boundaries
/// when explicit fades are zero (eliminates clicks/pops at hard cuts).
pub const CUT_MICRO_FADE_SECONDS: f64 = 0.015;

/// Micro-crossfade duration (15 ms) applied at the edges of stem drum dropout windows
/// so drum mutes and re-entries are click-free.
pub const DRUM_DROPOUT_FADE_SECONDS: f64 = CUT_MICRO_FADE_SECONDS;

/// Sub-block size (samples) between control-rate parameter evaluations.
/// 32 samples at 48 kHz = 0.67 ms, with per-sample linear ramping inside each sub-block.
const SUBBLOCK_FRAMES: usize = 32;

/// Minimum audible frequency for biquad filters.
const MIN_FILTER_HZ: f64 = 20.0;

/// Converts decibels to linear amplitude gain (`10^(db/20)`).
#[inline]
pub fn db_to_linear(db: f64) -> f64 {
    10.0_f64.powf(db / 20.0)
}

/// Converts linear amplitude to decibels (`20 * log10(amp)`), returning `-120.0` at zero.
#[inline]
pub fn linear_to_db(linear: f64) -> f64 {
    if linear <= 1e-6 {
        -120.0
    } else {
        20.0 * linear.log10()
    }
}

/// Equal-power fade-in curve (`sin(progress * pi/2)`), in `0.0..=1.0`.
#[inline]
pub fn equal_power_fade_in(progress: f64) -> f64 {
    (progress.clamp(0.0, 1.0) * FRAC_PI_2).sin()
}

/// Equal-power fade-out curve (`cos(progress * pi/2)`), in `0.0..=1.0`.
#[inline]
pub fn equal_power_fade_out(progress: f64) -> f64 {
    (progress.clamp(0.0, 1.0) * FRAC_PI_2).cos()
}

/// Stereo equal-power balance panning for `pan` in `-1.0..=1.0`.
///
/// At center (`pan = 0.0`) returns `(1.0, 1.0)` so stereo stems keep exact unity gain.
/// Panning left (`-1.0`) attenuates the right channel along a cosine curve; panning right (`+1.0`)
/// attenuates the left channel along a cosine curve.
#[inline]
pub fn pan_gains(pan: f32) -> (f32, f32) {
    let p = pan.clamp(-1.0, 1.0) as f64;
    if p < 0.0 {
        (1.0, ((-p) * FRAC_PI_2).cos() as f32)
    } else if p > 0.0 {
        ((p * FRAC_PI_2).cos() as f32, 1.0)
    } else {
        (1.0, 1.0)
    }
}

/// Biquad filter topology.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BiquadMode {
    Lowpass,
    Highpass,
    LowShelf,
    HighShelf,
    PeakingEq,
    Bandpass,
}

/// Normalized Direct-Form II Transposed biquad coefficients (`a0 = 1.0`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BiquadCoeffs {
    pub b0: f64,
    pub b1: f64,
    pub b2: f64,
    pub a1: f64,
    pub a2: f64,
}

impl BiquadCoeffs {
    /// Unity passthrough filter (`y[n] = x[n]`).
    pub const IDENTITY: Self = Self {
        b0: 1.0,
        b1: 0.0,
        b2: 0.0,
        a1: 0.0,
        a2: 0.0,
    };

    /// Computes RBJ Audio EQ Cookbook coefficients for `mode`, `cutoff_hz`, `q`, and `gain_db`.
    pub fn design(
        mode: BiquadMode,
        sample_rate: f64,
        cutoff_hz: f64,
        q: f64,
        gain_db: f64,
    ) -> Self {
        let nyquist = (sample_rate * 0.49).max(MIN_FILTER_HZ + 1.0);
        let freq = cutoff_hz.clamp(MIN_FILTER_HZ, nyquist);
        let q = q.max(0.1);
        let w0 = 2.0 * PI * freq / sample_rate;
        let cos_w0 = w0.cos();
        let sin_w0 = w0.sin();
        let alpha = sin_w0 / (2.0 * q);

        let (b0, b1, b2, a0, a1, a2) = match mode {
            BiquadMode::Lowpass => {
                let b1 = 1.0 - cos_w0;
                let b0 = b1 * 0.5;
                (b0, b1, b0, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha)
            }
            BiquadMode::Highpass => {
                let b1 = -(1.0 + cos_w0);
                let b0 = (1.0 + cos_w0) * 0.5;
                (b0, b1, b0, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha)
            }
            BiquadMode::Bandpass => (alpha, 0.0, -alpha, 1.0 + alpha, -2.0 * cos_w0, 1.0 - alpha),
            BiquadMode::PeakingEq => {
                let a = 10.0_f64.powf(gain_db / 40.0);
                (
                    1.0 + alpha * a,
                    -2.0 * cos_w0,
                    1.0 - alpha * a,
                    1.0 + alpha / a,
                    -2.0 * cos_w0,
                    1.0 - alpha / a,
                )
            }
            BiquadMode::LowShelf => {
                let a = 10.0_f64.powf(gain_db / 40.0);
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                let a_plus_1 = a + 1.0;
                let a_minus_1 = a - 1.0;
                (
                    a * (a_plus_1 - a_minus_1 * cos_w0 + two_sqrt_a_alpha),
                    2.0 * a * (a_minus_1 - a_plus_1 * cos_w0),
                    a * (a_plus_1 - a_minus_1 * cos_w0 - two_sqrt_a_alpha),
                    a_plus_1 + a_minus_1 * cos_w0 + two_sqrt_a_alpha,
                    -2.0 * (a_minus_1 + a_plus_1 * cos_w0),
                    a_plus_1 + a_minus_1 * cos_w0 - two_sqrt_a_alpha,
                )
            }
            BiquadMode::HighShelf => {
                let a = 10.0_f64.powf(gain_db / 40.0);
                let two_sqrt_a_alpha = 2.0 * a.sqrt() * alpha;
                let a_plus_1 = a + 1.0;
                let a_minus_1 = a - 1.0;
                (
                    a * (a_plus_1 + a_minus_1 * cos_w0 + two_sqrt_a_alpha),
                    -2.0 * a * (a_minus_1 + a_plus_1 * cos_w0),
                    a * (a_plus_1 + a_minus_1 * cos_w0 - two_sqrt_a_alpha),
                    a_plus_1 - a_minus_1 * cos_w0 + two_sqrt_a_alpha,
                    2.0 * (a_minus_1 - a_plus_1 * cos_w0),
                    a_plus_1 - a_minus_1 * cos_w0 - two_sqrt_a_alpha,
                )
            }
        };

        let inv_a0 = 1.0 / a0;
        Self {
            b0: b0 * inv_a0,
            b1: b1 * inv_a0,
            b2: b2 * inv_a0,
            a1: a1 * inv_a0,
            a2: a2 * inv_a0,
        }
    }

    #[inline]
    fn lerp(self, target: Self, t: f64) -> Self {
        Self {
            b0: self.b0 + (target.b0 - self.b0) * t,
            b1: self.b1 + (target.b1 - self.b1) * t,
            b2: self.b2 + (target.b2 - self.b2) * t,
            a1: self.a1 + (target.a1 - self.a1) * t,
            a2: self.a2 + (target.a2 - self.a2) * t,
        }
    }
}

/// Stereo Direct-Form II Transposed biquad state.
#[derive(Debug, Clone, Default)]
pub struct StereoBiquad {
    coeffs: BiquadCoeffs,
    s1_l: f64,
    s2_l: f64,
    s1_r: f64,
    s2_r: f64,
}

impl Default for BiquadCoeffs {
    fn default() -> Self {
        Self::IDENTITY
    }
}

impl StereoBiquad {
    pub fn new(coeffs: BiquadCoeffs) -> Self {
        Self {
            coeffs,
            s1_l: 0.0,
            s2_l: 0.0,
            s1_r: 0.0,
            s2_r: 0.0,
        }
    }

    pub fn set_coeffs(&mut self, coeffs: BiquadCoeffs) {
        self.coeffs = coeffs;
    }

    pub fn reset(&mut self) {
        self.s1_l = 0.0;
        self.s2_l = 0.0;
        self.s1_r = 0.0;
        self.s2_r = 0.0;
    }

    #[inline]
    pub fn process_sample(&mut self, l: f64, r: f64) -> (f64, f64) {
        let c = self.coeffs;
        let yl = c.b0 * l + self.s1_l;
        self.s1_l = c.b1 * l - c.a1 * yl + self.s2_l;
        self.s2_l = c.b2 * l - c.a2 * yl;

        let yr = c.b0 * r + self.s1_r;
        self.s1_r = c.b1 * r - c.a1 * yr + self.s2_r;
        self.s2_r = c.b2 * r - c.a2 * yr;
        (yl, yr)
    }
}

/// Zipper-free stereo biquad filter that smoothly ramps coefficients and wet/dry mix
/// across each sub-block (`0.0` cutoff = fully open / bypassed).
#[derive(Debug, Clone)]
pub struct SmoothedBiquad {
    mode: BiquadMode,
    sample_rate: f64,
    q: f64,
    open_hz: f64,
    current_coeffs: BiquadCoeffs,
    current_mix: f64,
    initialized: bool,
    state: StereoBiquad,
}

impl SmoothedBiquad {
    pub fn new_lowpass(sample_rate: f64) -> Self {
        Self {
            mode: BiquadMode::Lowpass,
            sample_rate,
            q: 1.0 / SQRT_2,
            open_hz: 20_000.0,
            current_coeffs: BiquadCoeffs::design(
                BiquadMode::Lowpass,
                sample_rate,
                20_000.0,
                1.0 / SQRT_2,
                0.0,
            ),
            current_mix: 0.0,
            initialized: false,
            state: StereoBiquad::default(),
        }
    }

    pub fn new_highpass(sample_rate: f64) -> Self {
        Self {
            mode: BiquadMode::Highpass,
            sample_rate,
            q: 1.0 / SQRT_2,
            open_hz: 20.0,
            current_coeffs: BiquadCoeffs::design(
                BiquadMode::Highpass,
                sample_rate,
                20.0,
                1.0 / SQRT_2,
                0.0,
            ),
            current_mix: 0.0,
            initialized: false,
            state: StereoBiquad::default(),
        }
    }

    pub fn reset(&mut self) {
        self.state.reset();
        self.initialized = false;
    }

    /// Processes a stereo sub-block, smoothly ramping from the previous cutoff/mix to `target_cutoff_hz`.
    /// Passing `target_cutoff_hz <= 0.0` smoothly fades wet mix to `0.0` (bypassed/open).
    pub fn process_subblock(&mut self, left: &mut [f32], right: &mut [f32], target_cutoff_hz: f64) {
        let len = left.len().min(right.len());
        if len == 0 {
            return;
        }
        let target_mix = if target_cutoff_hz > 0.0 { 1.0 } else { 0.0 };
        let effective_hz = if target_cutoff_hz > 0.0 {
            target_cutoff_hz
        } else {
            self.open_hz
        };
        let target_coeffs =
            BiquadCoeffs::design(self.mode, self.sample_rate, effective_hz, self.q, 0.0);

        if !self.initialized {
            self.current_coeffs = target_coeffs;
            self.current_mix = target_mix;
            self.initialized = true;
        }

        // Fast bypass when completely open at both ends of the sub-block.
        if self.current_mix == 0.0 && target_mix == 0.0 {
            self.current_coeffs = target_coeffs;
            return;
        }

        let start_coeffs = self.current_coeffs;
        let start_mix = self.current_mix;
        let inv_len = 1.0 / len as f64;

        for i in 0..len {
            let t = (i + 1) as f64 * inv_len;
            let coeffs = start_coeffs.lerp(target_coeffs, t);
            let mix = start_mix + (target_mix - start_mix) * t;
            self.state.set_coeffs(coeffs);
            let xl = left[i] as f64;
            let xr = right[i] as f64;
            let (yl, yr) = self.state.process_sample(xl, xr);
            left[i] = (xl + (yl - xl) * mix) as f32;
            right[i] = (xr + (yr - xr) * mix) as f32;
        }

        self.current_coeffs = target_coeffs;
        self.current_mix = target_mix;
    }
}

/// Spoken voice cleanup chain ported from ArtCraft FilmCraft
/// (`filmcraft/crates/project/src/essential.rs`: `EssentialSound::effects`, `EQ_PRESETS`,
/// `rumble_cutoff`, MIT OR Apache-2.0, Copyright (c) the ArtCraft authors):
/// 90 Hz rumble highpass, 6 kHz dynamic de-esser, RMS voice compressor, and 3-band Balanced Voice EQ.
#[derive(Debug, Clone)]
pub struct VoiceCleanupChain {
    rumble_hp: StereoBiquad,
    deess_detect: StereoBiquad,
    deess_env: f64,
    deess_threshold_lin: f64,
    deess_min_gain: f64,
    deess_attack: f64,
    deess_release: f64,
    comp: BusCompressor,
    eq_low: StereoBiquad,
    eq_mid: StereoBiquad,
    eq_high: StereoBiquad,
}

impl VoiceCleanupChain {
    /// Builds kino's default voice cleanup chain for a line measured at `line_lufs`
    /// (uses `-24.0 dB` fallback threshold when `line_lufs` is `None`).
    pub fn new(sample_rate: f64, line_lufs: Option<f64>) -> Self {
        let q_butterworth = 1.0 / SQRT_2;
        let threshold_db = line_lufs.map(|l| l + 7.5).unwrap_or(-24.0);
        let comp = BusCompressor::new(
            sample_rate,
            BusCompressorConfig {
                enabled: true,
                threshold_db,
                ratio: 3.0,
                attack_ms: 5.0,
                release_ms: 120.0,
                knee_db: 2.0,
                makeup_db: 0.0,
            },
        );
        Self {
            rumble_hp: StereoBiquad::new(BiquadCoeffs::design(
                BiquadMode::Highpass,
                sample_rate,
                90.0,
                q_butterworth,
                0.0,
            )),
            deess_detect: StereoBiquad::new(BiquadCoeffs::design(
                BiquadMode::Bandpass,
                sample_rate,
                6000.0,
                2.0,
                0.0,
            )),
            deess_env: 0.0,
            deess_threshold_lin: db_to_linear(-12.0),
            deess_min_gain: db_to_linear(-12.0),
            deess_attack: (-1.0 / (0.002 * sample_rate)).exp(),
            deess_release: (-1.0 / (0.040 * sample_rate)).exp(),
            comp,
            eq_low: StereoBiquad::new(BiquadCoeffs::design(
                BiquadMode::LowShelf,
                sample_rate,
                120.0,
                q_butterworth,
                -1.5,
            )),
            eq_mid: StereoBiquad::new(BiquadCoeffs::design(
                BiquadMode::PeakingEq,
                sample_rate,
                3000.0,
                1.0,
                1.5,
            )),
            eq_high: StereoBiquad::new(BiquadCoeffs::design(
                BiquadMode::HighShelf,
                sample_rate,
                10_000.0,
                q_butterworth,
                1.0,
            )),
        }
    }

    pub fn reset(&mut self) {
        self.rumble_hp.reset();
        self.deess_detect.reset();
        self.deess_env = 0.0;
        self.comp.reset();
        self.eq_low.reset();
        self.eq_mid.reset();
        self.eq_high.reset();
    }

    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        let len = left.len().min(right.len());
        for i in 0..len {
            // 1. 90 Hz rumble cut
            let (mut l, mut r) = self
                .rumble_hp
                .process_sample(left[i] as f64, right[i] as f64);

            // 2. 6 kHz dynamic de-esser (attenuates only the sibilant bandpass component)
            let (sib_l, sib_r) = self.deess_detect.process_sample(l, r);
            let sib_peak = sib_l.abs().max(sib_r.abs());
            let coeff = if sib_peak > self.deess_env {
                self.deess_attack
            } else {
                self.deess_release
            };
            self.deess_env = coeff * self.deess_env + (1.0 - coeff) * sib_peak;
            if self.deess_env > self.deess_threshold_lin {
                let over = self.deess_threshold_lin / self.deess_env;
                let band_gain = over.max(self.deess_min_gain);
                let cut = 1.0 - band_gain;
                l -= sib_l * cut * 0.6;
                r -= sib_r * cut * 0.6;
            }

            // 3. Gentle voice compressor
            let (cl, cr) = self.comp.process_sample(l, r);

            // 4. 3-band Balanced Voice EQ
            let (el, er) = self.eq_low.process_sample(cl, cr);
            let (el, er) = self.eq_mid.process_sample(el, er);
            let (el, er) = self.eq_high.process_sample(el, er);

            left[i] = el as f32;
            right[i] = er as f32;
        }
    }
}

/// Configuration for the stereo-linked soft-knee [`BusCompressor`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct BusCompressorConfig {
    pub enabled: bool,
    pub threshold_db: f64,
    pub ratio: f64,
    pub attack_ms: f64,
    pub release_ms: f64,
    pub knee_db: f64,
    pub makeup_db: f64,
}

impl BusCompressorConfig {
    /// Disabled passthrough bus compressor.
    pub const OFF: Self = Self {
        enabled: false,
        threshold_db: -6.0,
        ratio: 2.0,
        attack_ms: 10.0,
        release_ms: 100.0,
        knee_db: 4.0,
        makeup_db: 0.0,
    };

    /// Gentle master bus glue compressor (`-6 dBFS`, `2:1`, `10 ms` attack, `100 ms` release).
    pub const GENTLE: Self = Self {
        enabled: true,
        threshold_db: -6.0,
        ratio: 2.0,
        attack_ms: 10.0,
        release_ms: 100.0,
        knee_db: 4.0,
        makeup_db: 0.0,
    };
}

impl Default for BusCompressorConfig {
    fn default() -> Self {
        Self::OFF
    }
}

/// Stereo-linked soft-knee RMS bus compressor.
#[derive(Debug, Clone)]
pub struct BusCompressor {
    config: BusCompressorConfig,
    attack_coeff: f64,
    release_coeff: f64,
    makeup_lin: f64,
    env_sq: f64,
    gain_db: f64,
}

impl BusCompressor {
    pub fn new(sample_rate: f64, config: BusCompressorConfig) -> Self {
        let sr = sample_rate.max(1.0);
        let attack_s = (config.attack_ms / 1000.0).max(0.0005);
        let release_s = (config.release_ms / 1000.0).max(0.005);
        Self {
            config,
            attack_coeff: (-1.0 / (attack_s * sr)).exp(),
            release_coeff: (-1.0 / (release_s * sr)).exp(),
            makeup_lin: db_to_linear(config.makeup_db),
            env_sq: 0.0,
            gain_db: 0.0,
        }
    }

    pub fn is_enabled(&self) -> bool {
        self.config.enabled
    }

    pub fn reset(&mut self) {
        self.env_sq = 0.0;
        self.gain_db = 0.0;
    }

    #[inline]
    pub fn process_sample(&mut self, l: f64, r: f64) -> (f64, f64) {
        if !self.config.enabled {
            return (l, r);
        }
        let energy = 0.5 * (l * l + r * r);
        let rms_coeff = if energy > self.env_sq {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.env_sq = rms_coeff * self.env_sq + (1.0 - rms_coeff) * energy;
        let level_db = linear_to_db(self.env_sq.sqrt());

        let thresh = self.config.threshold_db;
        let ratio = self.config.ratio.max(1.0);
        let knee = self.config.knee_db.max(0.0);
        let over = level_db - thresh;

        let target_gr_db = if knee > 0.0 && over > -knee * 0.5 && over < knee * 0.5 {
            let x = over + knee * 0.5;
            -((1.0 - 1.0 / ratio) * x * x / (2.0 * knee))
        } else if over >= knee * 0.5 {
            -(over * (1.0 - 1.0 / ratio))
        } else {
            0.0
        };

        let smooth_coeff = if target_gr_db < self.gain_db {
            self.attack_coeff
        } else {
            self.release_coeff
        };
        self.gain_db = smooth_coeff * self.gain_db + (1.0 - smooth_coeff) * target_gr_db;
        let gain = db_to_linear(self.gain_db) * self.makeup_lin;
        (l * gain, r * gain)
    }
}

/// 4x polyphase windowed-sinc FIR interpolator for ITU-R BS.1770 style true-peak estimation.
#[derive(Debug, Clone)]
struct TruePeakDetector4x {
    hist_l: [f64; 12],
    hist_r: [f64; 12],
    pos: usize,
    /// Three fractional phase sub-filters (phase 0.25, 0.50, 0.75) of length 12.
    phases: [[f64; 12]; 3],
}

impl TruePeakDetector4x {
    fn new() -> Self {
        let mut phases = [[0.0_f64; 12]; 3];
        for (p_idx, frac) in [0.25_f64, 0.50, 0.75].iter().enumerate() {
            let mut sum = 0.0;
            for (k, slot) in phases[p_idx].iter_mut().enumerate() {
                // Centered around tap 5 + frac
                let x = (k as f64) - 5.0 - *frac;
                let sinc = if x.abs() < 1e-12 {
                    1.0
                } else {
                    (PI * x).sin() / (PI * x)
                };
                // Blackman window over 12 taps
                let w_arg = 2.0 * PI * (k as f64 + 0.5) / 12.0;
                let win = 0.42 - 0.5 * w_arg.cos() + 0.08 * (2.0 * w_arg).cos();
                *slot = sinc * win;
                sum += *slot;
            }
            if sum.abs() > 1e-12 {
                for coeff in &mut phases[p_idx] {
                    *coeff /= sum;
                }
            }
        }
        Self {
            hist_l: [0.0; 12],
            hist_r: [0.0; 12],
            pos: 0,
            phases,
        }
    }

    fn reset(&mut self) {
        self.hist_l = [0.0; 12];
        self.hist_r = [0.0; 12];
        self.pos = 0;
    }

    /// Pushes one stereo sample and returns the estimated 4x oversampled true peak amplitude.
    #[inline]
    fn push_and_peak(&mut self, l: f64, r: f64) -> f64 {
        self.hist_l[self.pos] = l;
        self.hist_r[self.pos] = r;
        let center = (self.pos + 7) % 12; // 5 samples delay to align with polyphase center
        let mut peak = self.hist_l[center].abs().max(self.hist_r[center].abs());
        // Also include the incoming sample directly so zero-delay transients never slip past.
        peak = peak.max(l.abs()).max(r.abs());

        for coeffs in &self.phases {
            let mut acc_l = 0.0;
            let mut acc_r = 0.0;
            for (k, &c) in coeffs.iter().enumerate() {
                let idx = (self.pos + 12 - k) % 12;
                acc_l += self.hist_l[idx] * c;
                acc_r += self.hist_r[idx] * c;
            }
            peak = peak.max(acc_l.abs()).max(acc_r.abs());
        }

        self.pos = (self.pos + 1) % 12;
        peak
    }
}

/// Stereo-linked look-ahead brickwall true-peak limiter (`-1.0 dBTP` default ceiling).
///
/// Uses a 5 ms look-ahead delay ring, 4x oversampled true-peak detection, smooth attack/release
/// gain envelope, and a final hard ceiling clamp so true peaks never exceed `ceiling_db`.
#[derive(Debug, Clone)]
pub struct TruePeakLimiter {
    ceiling_db: f64,
    ceiling_lin: f64,
    lookahead_frames: usize,
    delay_l: Vec<f64>,
    delay_r: Vec<f64>,
    /// Peaks still inside the look-ahead that no later peak has passed, loudest first, each with
    /// the frame it came in on. The first is the loudest peak of the whole look-ahead.
    peaks: VecDeque<(u64, f64)>,
    frame: u64,
    write_pos: usize,
    detector: TruePeakDetector4x,
    current_gain: f64,
    attack_coeff: f64,
    release_coeff: f64,
}

impl TruePeakLimiter {
    /// Creates a limiter at `sample_rate` with `ceiling_db` (e.g. `-1.0` dBTP),
    /// `attack_ms` look-ahead (e.g. `5.0` ms), and `release_ms` (e.g. `50.0` ms).
    pub fn new(sample_rate: u32, ceiling_db: f64, attack_ms: f64, release_ms: f64) -> Self {
        let sr = (sample_rate.max(1)) as f64;
        let lookahead_frames = ((attack_ms / 1000.0) * sr).round().max(1.0) as usize;
        // Leave a tiny 0.05 dB internal safety margin so 4x sinc inter-sample peaks stay <= ceiling_db.
        let ceiling_lin = db_to_linear(ceiling_db - 0.05);
        let attack_coeff = (-4.0 / lookahead_frames as f64).exp();
        let release_samples = ((release_ms / 1000.0) * sr).max(1.0);
        let release_coeff = (-1.0 / release_samples).exp();

        Self {
            ceiling_db,
            ceiling_lin,
            lookahead_frames,
            delay_l: vec![0.0; lookahead_frames],
            delay_r: vec![0.0; lookahead_frames],
            peaks: VecDeque::with_capacity(lookahead_frames),
            frame: 0,
            write_pos: 0,
            detector: TruePeakDetector4x::new(),
            current_gain: 1.0,
            attack_coeff,
            release_coeff,
        }
    }

    /// Creates a standard kino master brickwall limiter (`-1.0 dBTP`, 5 ms lookahead, 50 ms release).
    pub fn standard(sample_rate: u32) -> Self {
        Self::new(sample_rate, TRUE_PEAK_TARGET_DBTP, 5.0, 50.0)
    }

    /// Configured ceiling in dBTP.
    pub fn ceiling_db(&self) -> f64 {
        self.ceiling_db
    }

    /// Exact look-ahead latency in frames (used for zero-latency offline compensation).
    pub fn latency_frames(&self) -> usize {
        self.lookahead_frames
    }

    /// Clears delay lines and gain envelope (called on seek/scrub).
    pub fn reset(&mut self) {
        self.delay_l.fill(0.0);
        self.delay_r.fill(0.0);
        self.peaks.clear();
        self.frame = 0;
        self.write_pos = 0;
        self.detector.reset();
        self.current_gain = 1.0;
    }

    /// Processes one stereo frame through the look-ahead true-peak limiter.
    #[inline]
    pub fn process_sample(&mut self, in_l: f64, in_r: f64) -> (f64, f64) {
        let tp = self.detector.push_and_peak(in_l, in_r);

        let out_l = self.delay_l[self.write_pos];
        let out_r = self.delay_r[self.write_pos];

        self.delay_l[self.write_pos] = in_l;
        self.delay_r[self.write_pos] = in_r;
        while self.peaks.back().is_some_and(|&(_, peak)| peak <= tp) {
            self.peaks.pop_back();
        }
        self.peaks.push_back((self.frame, tp));
        while self
            .peaks
            .front()
            .is_some_and(|&(frame, _)| frame + self.lookahead_frames as u64 <= self.frame)
        {
            self.peaks.pop_front();
        }
        self.frame += 1;
        self.write_pos = (self.write_pos + 1) % self.lookahead_frames;

        // Sliding window maximum across the look-ahead horizon guarantees smooth pre-attenuation.
        let loudest = self.peaks.front().map_or(0.0, |&(_, peak)| peak);
        let window_peak = out_l.abs().max(out_r.abs()).max(loudest);

        let target_gain = if window_peak > self.ceiling_lin {
            self.ceiling_lin / window_peak
        } else {
            1.0
        };

        if target_gain < self.current_gain {
            // Fast look-ahead attack, clamped so gain never stays above immediate brickwall need.
            let immediate_peak = out_l.abs().max(out_r.abs());
            let immediate_gain = if immediate_peak > self.ceiling_lin {
                self.ceiling_lin / immediate_peak
            } else {
                1.0
            };
            let smoothed =
                self.attack_coeff * self.current_gain + (1.0 - self.attack_coeff) * target_gain;
            self.current_gain = smoothed.min(immediate_gain);
        } else {
            self.current_gain =
                self.release_coeff * self.current_gain + (1.0 - self.release_coeff) * target_gain;
        }

        let mut yl = out_l * self.current_gain;
        let mut yr = out_r * self.current_gain;

        // Final brickwall guard against any numerical overshoot.
        yl = yl.clamp(-self.ceiling_lin, self.ceiling_lin);
        yr = yr.clamp(-self.ceiling_lin, self.ceiling_lin);
        (yl, yr)
    }

    /// Processes an interleaved stereo buffer in place.
    pub fn process_interleaved_in_place(&mut self, buf: &mut [f32]) {
        for pair in buf.as_chunks_mut::<2>().0 {
            let (l, r) = self.process_sample(pair[0] as f64, pair[1] as f64);
            pair[0] = l as f32;
            pair[1] = r as f32;
        }
    }
}

/// Per-line voice leveling gain span (`from..to` in scene seconds, `gain_db` in dB).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LevelLine {
    pub from: f64,
    pub to: f64,
    pub gain_db: f64,
}

/// Pre-separated 4-stem PCM buffers attached to a [`MixerTrack`].
///
/// Populated externally (by Layer 4 from `kino-ml` / disk cache) so `kino-audio` remains pure
/// Layer-3 DSP with zero dependency on `kino-ml`.
#[derive(Debug, Clone)]
pub struct ExternalStemBuffers {
    pub vocals: Arc<StereoAudio>,
    pub drums: Arc<StereoAudio>,
    pub bass: Arc<StereoAudio>,
    pub other: Arc<StereoAudio>,
}

impl ExternalStemBuffers {
    /// Creates stem buffers from four decoded stereo clips.
    pub fn new(
        vocals: Arc<StereoAudio>,
        drums: Arc<StereoAudio>,
        bass: Arc<StereoAudio>,
        other: Arc<StereoAudio>,
    ) -> Self {
        Self {
            vocals,
            drums,
            bass,
            other,
        }
    }

    /// Decodes four pre-separated WAV/audio stem files from disk via `cache`.
    pub fn from_paths(
        vocals: &Path,
        drums: &Path,
        bass: &Path,
        other: &Path,
        cache: &DecodedClipCache,
    ) -> Result<Self, AudioError> {
        Ok(Self {
            vocals: cache.get_or_decode(vocals)?,
            drums: cache.get_or_decode(drums)?,
            bass: cache.get_or_decode(bass)?,
            other: cache.get_or_decode(other)?,
        })
    }
}

/// Smooth 15 ms half-cosine micro-crossfaded drum dropout envelope in `[0.0, 1.0]`.
///
/// Returns `1.0` outside dropout windows, ramps smoothly down to `0.0` over the first 15 ms of
/// each window, holds `0.0` across the interior, and ramps smoothly back up to `1.0` over the
/// final 15 ms (zero clicks).
#[inline]
pub fn drum_dropout_envelope(scene_time: f64, windows: &[(f64, f64)]) -> f64 {
    let mut gain = 1.0_f64;
    for &(start, end) in windows {
        if !start.is_finite() || !end.is_finite() || end <= start {
            continue;
        }
        if scene_time < start || scene_time > end {
            continue;
        }
        let fade = DRUM_DROPOUT_FADE_SECONDS.min(0.5 * (end - start));
        if fade <= 1e-6 {
            return 0.0;
        }
        let w_gain = if scene_time < start + fade {
            let u = ((scene_time - start) / fade).clamp(0.0, 1.0);
            0.5 * (1.0 + (PI * u).cos())
        } else if scene_time > end - fade {
            let u = ((scene_time - (end - fade)) / fade).clamp(0.0, 1.0);
            0.5 * (1.0 - (PI * u).cos())
        } else {
            0.0
        };
        gain = gain.min(w_gain);
    }
    gain
}

/// Dynamic envelope follower that ducks only the song's `vocals` stem underneath a voiceover key
/// track while leaving `drums`, `bass`, and `other` stems at full level.
#[derive(Debug, Clone)]
struct StemVocalDucker {
    det_attack_coeff: f64,
    det_release_coeff: f64,
    gr_attack_coeff: f64,
    gr_release_coeff: f64,
    env_sq: f64,
    current_gr_db: f64,
}

impl StemVocalDucker {
    fn new(sample_rate: f64) -> Self {
        let sr = sample_rate.max(1.0);
        Self {
            det_attack_coeff: (-1.0 / (0.004 * sr)).exp(),
            det_release_coeff: (-1.0 / (0.020 * sr)).exp(),
            gr_attack_coeff: (-1.0 / (0.008 * sr)).exp(),
            gr_release_coeff: (-1.0 / (0.090 * sr)).exp(),
            env_sq: 0.0,
            current_gr_db: 0.0,
        }
    }

    fn reset(&mut self) {
        self.env_sq = 0.0;
        self.current_gr_db = 0.0;
    }

    #[inline]
    fn next_gain(&mut self, key_sample: f32, max_duck_db: f64) -> f32 {
        let max_red = max_duck_db.abs();
        if max_red <= 1e-4 {
            return 1.0;
        }
        let energy = (key_sample as f64) * (key_sample as f64);
        let env_c = if energy > self.env_sq {
            self.det_attack_coeff
        } else {
            self.det_release_coeff
        };
        self.env_sq = env_c * self.env_sq + (1.0 - env_c) * energy;

        const THRESH_DB: f64 = -38.0;
        const SLOPE: f64 = 0.9; // 10:1 vocal ducking ratio above threshold
        let key_db = linear_to_db(self.env_sq.sqrt());
        let target_gr = if key_db > THRESH_DB {
            (-((key_db - THRESH_DB) * SLOPE)).max(-max_red)
        } else {
            0.0
        };

        let gr_c = if target_gr < self.current_gr_db {
            self.gr_attack_coeff
        } else {
            self.gr_release_coeff
        };
        self.current_gr_db = gr_c * self.current_gr_db + (1.0 - gr_c) * target_gr;
        db_to_linear(self.current_gr_db) as f32
    }
}

/// Which sound settings of a layer change over time.
#[derive(Debug, Clone, Copy)]
struct SoundMoves {
    volume: bool,
    lowpass: bool,
    highpass: bool,
}

/// A single audio clip or scene layer scheduled onto the [`AudioMixer`] timeline.
#[derive(Debug, Clone)]
pub struct MixerTrack {
    pub id: String,
    pub name: String,
    pub audio: Arc<StereoAudio>,
    /// The file second `audio` starts at: past 0 when only the seconds a scene plays are decoded.
    pub audio_from: f64,
    /// The whole file's length in seconds.
    pub file_seconds: f64,
    /// Optional pre-separated 4-stem PCM buffers for stem-aware mixing, drum dropouts, and
    /// vocal-only ducking.
    pub stems: Option<ExternalStemBuffers>,
    /// Optional stem-mixing recipe (per-stem gains, vocal-only ducking, drum dropout windows).
    pub stem_mix: Option<StemMixSpec>,
    /// Scene start time in seconds.
    pub start_seconds: f64,
    /// Source file offset in seconds at `start_seconds`.
    pub offset_seconds: f64,
    /// Audible clip duration on the scene timeline in seconds.
    pub duration_seconds: f64,
    /// Base linear volume (`0.0..=MAX_VOLUME`). Used when `layer` is `None`.
    pub volume: f64,
    /// Constant playback speed (`> 0.0`). Used when `layer` is `None`.
    pub speed: f64,
    /// Whether the clip plays in reverse. Used when `layer` is `None`.
    pub reverse: bool,
    /// Stereo pan in `-1.0..=1.0` (`0.0` = center).
    pub pan: f32,
    /// Optional clip equal-power fade-in duration in seconds.
    pub fade_in_seconds: f64,
    /// Optional clip equal-power fade-out duration in seconds.
    pub fade_out_seconds: f64,
    /// Static low-pass cutoff in Hz (`0.0` = open/off). Used when `layer` is `None`.
    pub lowpass_hz: f64,
    /// Static high-pass cutoff in Hz (`0.0` = open/off). Used when `layer` is `None`.
    pub highpass_hz: f64,
    /// Voice leveling gain in dB (applied before track volume).
    pub level_db: f64,
    /// Optional per-line voice leveling spans (overrides `level_db` inside each span).
    pub level_lines: Vec<LevelLine>,
    /// Optional `kino_schema::Layer` for live `kino_anim` evaluation (`volume_at`, `lowpass_at`,
    /// `highpass_at`, `media_sound_time`, `playback_windows`).
    pub layer: Option<Layer>,
    /// When true (default for `MediaPitch::Keep`), speed changes preserve pitch via WSOLA.
    pub pitch_keep: bool,
    /// When true, this track contributes to the automatic voice sidechain key bus.
    pub is_voice_trigger: bool,
    /// Configured sample rate for per-track FX processors.
    sample_rate: u32,
    /// Optional voice cleanup DSP chain.
    voice_chain: Option<VoiceCleanupChain>,
    /// Optional per-track cinema DSP FX rack (EQ, reverb, delay, saturation, transient, width,
    /// sidechain).
    fx_rack: Option<TrackFxRack>,
    /// Streaming WSOLA pitch-preserving time-stretcher (lazily allocated when needed).
    wsola: Option<WsolaTimeStretch>,
    /// Per-stem streaming WSOLA stretchers (lazily allocated when `stems` is active with speed != 1).
    stem_wsola: Option<Box<[WsolaTimeStretch; 4]>>,
    /// Dynamic vocal-only stem ducker keyed by the voiceover bus.
    stem_vocal_ducker: StemVocalDucker,
    lowpass: SmoothedBiquad,
    highpass: SmoothedBiquad,
    prev_gain: f32,
    prev_active: bool,
    /// Scratch of one block: file times at the edges of its sub-blocks.
    file_times: Vec<f64>,
}

impl MixerTrack {
    /// Creates a programmatic mixer track playing `audio` from `t = 0.0` at unity gain.
    pub fn new(name: impl Into<String>, audio: Arc<StereoAudio>) -> Self {
        let name = name.into();
        let duration = audio.duration_seconds();
        let sr_u32 = audio.sample_rate.max(1);
        let sr = sr_u32 as f64;
        Self {
            id: name.clone(),
            name,
            audio,
            audio_from: 0.0,
            file_seconds: duration,
            stems: None,
            stem_mix: None,
            start_seconds: 0.0,
            offset_seconds: 0.0,
            duration_seconds: duration,
            volume: 1.0,
            speed: 1.0,
            reverse: false,
            pan: 0.0,
            fade_in_seconds: 0.0,
            fade_out_seconds: 0.0,
            lowpass_hz: 0.0,
            highpass_hz: 0.0,
            level_db: 0.0,
            level_lines: Vec::new(),
            layer: None,
            pitch_keep: false,
            is_voice_trigger: false,
            sample_rate: sr_u32,
            voice_chain: None,
            fx_rack: None,
            wsola: None,
            stem_wsola: None,
            stem_vocal_ducker: StemVocalDucker::new(sr),
            lowpass: SmoothedBiquad::new_lowpass(sr),
            highpass: SmoothedBiquad::new_highpass(sr),
            prev_gain: 0.0,
            prev_active: false,
            file_times: Vec::new(),
        }
    }

    /// Creates a mixer track driven directly by a `kino_schema::Layer` and its resolved playback range.
    pub fn from_layer(
        layer: Layer,
        range: MediaPlaybackRange,
        audio: Arc<StereoAudio>,
        sample_rate: u32,
    ) -> Self {
        Self::from_layer_with_bpm(layer, range, audio, sample_rate, None)
    }

    /// Creates a mixer track driven by a `kino_schema::Layer`, resolving tempo-synced delay
    /// against `scene_bpm` when `DelayFx::bpm` is not explicitly set.
    pub fn from_layer_with_bpm(
        layer: Layer,
        range: MediaPlaybackRange,
        audio: Arc<StereoAudio>,
        sample_rate: u32,
        scene_bpm: Option<f64>,
    ) -> Self {
        Self::from_layer_sound(
            layer,
            range,
            ClipSound::whole(audio),
            sample_rate,
            scene_bpm,
        )
    }

    /// [`Self::from_layer_with_bpm`] playing `sound`, which may be only a part of its file.
    fn from_layer_sound(
        layer: Layer,
        range: MediaPlaybackRange,
        sound: ClipSound,
        sample_rate: u32,
        scene_bpm: Option<f64>,
    ) -> Self {
        let sr_u32 = sample_rate.max(1);
        let sr = sr_u32 as f64;
        let pan = layer
            .extra
            .get("pan")
            .and_then(|v| v.as_f64())
            .unwrap_or(0.0)
            .clamp(-1.0, 1.0) as f32;
        let voice_chain = if layer.voice_level.is_some() && layer.voice_cleanup != Some(false) {
            Some(VoiceCleanupChain::new(sr, layer.voice_level))
        } else {
            None
        };
        let is_voice_trigger = layer.voice_level.is_some() || layer.voice_cleanup == Some(true);
        let level_db = layer.voice_lift.unwrap_or(0.0);
        let speed = constant_speed(&layer);
        let reverse = is_reversed(&layer);
        let volume = layer.volume.clamp(0.0, MAX_VOLUME);
        let lowpass_hz = layer.lowpass.unwrap_or(0.0);
        let highpass_hz = layer.highpass.unwrap_or(0.0);
        let pitch_keep = layer.media_pitch.unwrap_or(MediaPitch::Keep) == MediaPitch::Keep;

        // Clamp J/L-cut duration cleanly against actual decoded audio duration.
        let mut duration_seconds = range.duration.max(0.0);
        let audio_dur = sound.file_seconds;
        if !reverse && audio_dur > 0.0 && (layer.audio_lead_s > 0.0 || layer.audio_trail_s > 0.0) {
            let max_play = ((audio_dur - range.offset).max(0.0)) / speed.max(0.01);
            duration_seconds = duration_seconds.min(max_play);
        }

        // Auto-apply short smooth lead/trail fades on J/L-cut handles when no volume animation
        // already fades the boundary.
        let has_vol_anim = animates_volume(&layer);
        let fade_in_seconds = if !has_vol_anim && layer.audio_lead_s > 0.0 {
            (layer.audio_lead_s * 0.2)
                .clamp(0.02, 0.08)
                .min(duration_seconds * 0.25)
        } else {
            0.0
        };
        let fade_out_seconds = if !has_vol_anim && layer.audio_trail_s > 0.0 {
            (layer.audio_trail_s * 0.25)
                .clamp(0.04, 0.15)
                .min(duration_seconds * 0.25)
        } else {
            0.0
        };

        let fx_rack = layer
            .audio_fx
            .as_ref()
            .map(|fx| TrackFxRack::new(sr, fx, scene_bpm));
        let stem_mix = layer.stem_mix.clone();

        Self {
            id: layer.id.clone(),
            name: layer.name.clone(),
            audio: sound.audio,
            audio_from: sound.from,
            file_seconds: sound.file_seconds,
            stems: None,
            stem_mix,
            start_seconds: range.start,
            offset_seconds: range.offset,
            duration_seconds,
            volume,
            speed,
            reverse,
            pan,
            fade_in_seconds,
            fade_out_seconds,
            lowpass_hz,
            highpass_hz,
            level_db,
            level_lines: Vec::new(),
            layer: Some(layer),
            pitch_keep,
            is_voice_trigger,
            sample_rate: sr_u32,
            voice_chain,
            fx_rack,
            wsola: None,
            stem_wsola: None,
            stem_vocal_ducker: StemVocalDucker::new(sr),
            lowpass: SmoothedBiquad::new_lowpass(sr),
            highpass: SmoothedBiquad::new_highpass(sr),
            prev_gain: 0.0,
            prev_active: false,
            file_times: Vec::new(),
        }
    }

    pub fn with_id(mut self, id: impl Into<String>) -> Self {
        self.id = id.into();
        self
    }

    /// Attaches pre-separated 4-stem PCM buffers for stem-aware mixing on this track.
    pub fn with_stems(mut self, stems: ExternalStemBuffers) -> Self {
        self.stems = Some(stems);
        self
    }

    /// Attaches a [`StemMixSpec`] (per-stem gains, vocal-only ducking, drum dropout windows).
    pub fn with_stem_mix(mut self, spec: StemMixSpec) -> Self {
        self.stem_mix = Some(spec);
        self
    }

    pub fn with_pitch_keep(mut self, keep: bool) -> Self {
        self.pitch_keep = keep;
        self
    }

    pub fn with_voice_trigger(mut self, is_trigger: bool) -> Self {
        self.is_voice_trigger = is_trigger;
        self
    }

    pub fn with_audio_fx(self, fx: AudioFxRack) -> Self {
        self.with_audio_fx_bpm(fx, None)
    }

    pub fn with_audio_fx_bpm(mut self, fx: AudioFxRack, scene_bpm: Option<f64>) -> Self {
        let sr = self.sample_rate.max(1) as f64;
        self.fx_rack = Some(TrackFxRack::new(sr, &fx, scene_bpm));
        self
    }

    pub fn with_start(mut self, seconds: f64) -> Self {
        self.start_seconds = seconds.max(0.0);
        self
    }

    pub fn with_offset(mut self, seconds: f64) -> Self {
        self.offset_seconds = seconds.max(0.0);
        self
    }

    pub fn with_duration(mut self, seconds: f64) -> Self {
        self.duration_seconds = seconds.max(0.0);
        self
    }

    pub fn with_volume(mut self, volume: f64) -> Self {
        self.volume = volume.clamp(0.0, MAX_VOLUME);
        self
    }

    pub fn with_speed(mut self, speed: f64) -> Self {
        self.speed = speed.max(0.01);
        self
    }

    pub fn with_reverse(mut self, reverse: bool) -> Self {
        self.reverse = reverse;
        self
    }

    pub fn with_pan(mut self, pan: f32) -> Self {
        self.pan = pan.clamp(-1.0, 1.0);
        self
    }

    pub fn with_fades(mut self, fade_in_seconds: f64, fade_out_seconds: f64) -> Self {
        self.fade_in_seconds = fade_in_seconds.max(0.0);
        self.fade_out_seconds = fade_out_seconds.max(0.0);
        self
    }

    pub fn with_lowpass(mut self, cutoff_hz: f64) -> Self {
        self.lowpass_hz = cutoff_hz.max(0.0);
        self
    }

    pub fn with_highpass(mut self, cutoff_hz: f64) -> Self {
        self.highpass_hz = cutoff_hz.max(0.0);
        self
    }

    pub fn with_level_db(mut self, db: f64) -> Self {
        self.level_db = db;
        self
    }

    pub fn with_level_lines(mut self, lines: Vec<LevelLine>) -> Self {
        self.level_lines = lines;
        self
    }

    pub fn with_voice_cleanup(mut self, sample_rate: u32, line_lufs: Option<f64>) -> Self {
        self.voice_chain = Some(VoiceCleanupChain::new(sample_rate.max(1) as f64, line_lufs));
        self
    }

    /// Scene end time of the dry clip audio in seconds.
    #[inline]
    pub fn end_seconds(&self) -> f64 {
        self.start_seconds + self.duration_seconds
    }

    /// Tail ring-out extension in seconds past `end_seconds()` for reverb and delay tails.
    #[inline]
    pub fn tail_seconds(&self) -> f64 {
        self.fx_rack.as_ref().map_or(0.0, TrackFxRack::tail_seconds)
    }

    /// Total scene end time including post-clip reverb and delay ring-out tails.
    #[inline]
    pub fn render_end_seconds(&self) -> f64 {
        self.end_seconds() + self.tail_seconds()
    }

    #[inline]
    pub fn has_sidechain(&self) -> bool {
        self.fx_rack
            .as_ref()
            .is_some_and(TrackFxRack::has_sidechain)
    }

    /// True when this track has external stem buffers and vocal-only ducking configured.
    #[inline]
    pub fn has_stem_vocal_ducking(&self) -> bool {
        self.stems.is_some()
            && self
                .stem_mix
                .as_ref()
                .is_some_and(|spec| spec.duck_vocals_under_voice_db.abs() > 1e-4)
    }

    /// True when this track requires a sidechain key signal (track FX sidechain or vocal-only
    /// stem ducking).
    #[inline]
    pub fn needs_sidechain_key(&self) -> bool {
        self.has_sidechain() || self.has_stem_vocal_ducking()
    }

    #[inline]
    pub fn sidechain_source_id(&self) -> Option<&str> {
        self.fx_rack
            .as_ref()
            .and_then(TrackFxRack::sidechain_source_id)
    }

    #[inline]
    fn uses_wsola(&self) -> bool {
        if !self.pitch_keep || self.reverse {
            return false;
        }
        if let Some(layer) = &self.layer
            && animates_speed(layer)
        {
            return true;
        }
        (self.speed - 1.0).abs() > 0.01
    }

    /// Resets stateful DSP filters on seek/scrub.
    pub fn reset_state(&mut self) {
        self.lowpass.reset();
        self.highpass.reset();
        if let Some(chain) = &mut self.voice_chain {
            chain.reset();
        }
        if let Some(fx) = &mut self.fx_rack {
            fx.reset();
        }
        if let Some(wsola) = &mut self.wsola {
            wsola.reset();
        }
        if let Some(sw) = &mut self.stem_wsola {
            for s in sw.iter_mut() {
                s.reset();
            }
        }
        self.stem_vocal_ducker.reset();
        self.prev_gain = 0.0;
        self.prev_active = false;
    }

    /// Evaluates the track's linear gain (volume * equal-power fades * voice leveling) at `scene_time`.
    pub(crate) fn evaluate_gain(&self, scene_time: f64) -> f64 {
        self.gain_at(scene_time, self.sound_moves())
    }

    /// Which of the layer's sound settings change over time. Finding out reads every animation of
    /// the layer, so a block asks once.
    fn sound_moves(&self) -> SoundMoves {
        let asks = |ask: fn(&Layer) -> bool| self.layer.as_ref().is_some_and(ask);
        SoundMoves {
            volume: asks(animates_volume),
            lowpass: asks(animates_lowpass),
            highpass: asks(animates_highpass),
        }
    }

    fn gain_at(&self, scene_time: f64, moves: SoundMoves) -> f64 {
        let base_vol = if let Some(layer) = &self.layer {
            if moves.volume {
                volume_at(layer, scene_time)
            } else {
                layer.volume.clamp(0.0, MAX_VOLUME)
            }
        } else {
            self.volume.clamp(0.0, MAX_VOLUME)
        };

        let local = scene_time - self.start_seconds;
        let fade_in = if self.fade_in_seconds > 0.0 && local < self.fade_in_seconds {
            equal_power_fade_in(local / self.fade_in_seconds)
        } else {
            1.0
        };
        let remaining = self.end_seconds() - scene_time;
        let fade_out = if self.fade_out_seconds > 0.0 && remaining < self.fade_out_seconds {
            equal_power_fade_out(1.0 - (remaining / self.fade_out_seconds).clamp(0.0, 1.0))
        } else {
            1.0
        };

        let level_db = self
            .level_lines
            .iter()
            .find(|line| scene_time >= line.from && scene_time < line.to)
            .map(|line| line.gain_db)
            .unwrap_or(self.level_db);

        let level_gain = if level_db.abs() > 1e-6 {
            db_to_linear(level_db)
        } else {
            1.0
        };

        base_vol * fade_in * fade_out * level_gain
    }

    pub(crate) fn evaluate_lowpass(&self, scene_time: f64) -> f64 {
        self.lowpass_hz_at(scene_time, self.sound_moves())
    }

    fn lowpass_hz_at(&self, scene_time: f64, moves: SoundMoves) -> f64 {
        if let Some(layer) = &self.layer {
            if moves.lowpass {
                lowpass_at(layer, scene_time)
            } else {
                layer.lowpass.unwrap_or(0.0).max(0.0)
            }
        } else {
            self.lowpass_hz
        }
    }

    pub(crate) fn evaluate_highpass(&self, scene_time: f64) -> f64 {
        self.highpass_hz_at(scene_time, self.sound_moves())
    }

    fn highpass_hz_at(&self, scene_time: f64, moves: SoundMoves) -> f64 {
        if let Some(layer) = &self.layer {
            if moves.highpass {
                highpass_at(layer, scene_time)
            } else {
                layer.highpass.unwrap_or(0.0).max(0.0)
            }
        } else {
            self.highpass_hz
        }
    }

    /// The clock of a clip that does not simply play 1 second a second. Building it reads every
    /// animation of the layer, so ask once for many times.
    pub(crate) fn media_clock(&self) -> Option<MediaClock<'_>> {
        let layer = self.layer.as_ref().filter(|layer| is_remapped(layer))?;
        Some(MediaClock::new(layer))
    }

    /// Maps a scene timestamp in seconds to a source buffer timestamp in seconds. Takes the
    /// track's `media_clock`.
    pub(crate) fn file_time_at(&self, scene_time: f64, clock: Option<&MediaClock<'_>>) -> f64 {
        let audio_dur = self.file_seconds;
        if let Some(layer) = &self.layer
            && let Some(clock) = clock
        {
            let vis_start = if layer.media_start.is_finite() {
                layer.media_start
            } else {
                0.0
            };
            let eff_dur = clock.duration();
            let vis_end = if eff_dur.is_finite() {
                vis_start + eff_dur
            } else {
                f64::INFINITY
            };
            if scene_time < vis_start {
                let t0 = clock.sound_time(vis_start);
                let dt = 0.01;
                let entry_speed = ((clock.sound_time(vis_start + dt) - t0) / dt).max(0.01);
                return (t0 - (vis_start - scene_time) * entry_speed).max(0.0);
            }
            if scene_time > vis_end {
                let t1 = clock.sound_time(vis_end);
                let dt = 0.01;
                let exit_speed =
                    ((t1 - clock.sound_time((vis_end - dt).max(vis_start))) / dt).max(0.01);
                let out = t1 + (scene_time - vis_end) * exit_speed;
                return if audio_dur > 0.0 {
                    out.min(audio_dur)
                } else {
                    out
                };
            }
            return clock.sound_time(scene_time);
        }
        let local = (scene_time - self.start_seconds).max(0.0);
        if self.reverse {
            let span = self.duration_seconds * self.speed;
            let file_end = (self.offset_seconds + span).min(audio_dur);
            (file_end - local * self.speed).max(0.0)
        } else {
            let out = self.offset_seconds + local * self.speed;
            if audio_dur > 0.0 {
                out.min(audio_dur)
            } else {
                out
            }
        }
    }

    /// The first and last file second this track plays, read along its clock.
    fn file_span(&self) -> (f64, f64) {
        let clock = self.media_clock();
        let steps = (self.duration_seconds / 0.05).ceil().max(1.0) as usize;
        (0..=steps)
            .map(|i| self.start_seconds + self.duration_seconds * i as f64 / steps as f64)
            .map(|time| self.file_time_at(time, clock.as_ref()))
            .fold((f64::INFINITY, 0.0), |(from, to), at| {
                (at.min(from), at.max(to))
            })
    }

    /// Renders `num_frames` starting at `start_sample` (at `output_sample_rate`) and accumulates
    /// into `mix_l` and `mix_r`, optionally keying a sidechain ducker and/or capturing mono key
    /// energy into `record_key_out`.
    #[allow(clippy::too_many_arguments)]
    fn render_add(
        &mut self,
        start_sample: u64,
        num_frames: usize,
        output_sample_rate: u32,
        mix_l: &mut [f32],
        mix_r: &mut [f32],
        scratch_l: &mut [f32],
        scratch_r: &mut [f32],
        sidechain_key: Option<&[f32]>,
        mut record_key_out: Option<&mut [f32]>,
    ) {
        let sr = output_sample_rate.max(1) as f64;
        let block_start_t = start_sample as f64 / sr;
        let block_end_t = (start_sample + num_frames as u64) as f64 / sr;
        let render_end_t = self.render_end_seconds();

        if block_end_t <= self.start_seconds || block_start_t >= render_end_t {
            if self.prev_active {
                self.reset_state();
            }
            return;
        }

        let audio_sr = self.audio.sample_rate.max(1) as f64;
        let (pan_l, pan_r) = pan_gains(self.pan);
        let moves = self.sound_moves();
        // Where the file is at the start of every sub-block, and at the end of the last.
        let mut file_times = std::mem::take(&mut self.file_times);
        file_times.clear();
        let clock = self.media_clock();
        for at in (0..num_frames).step_by(SUBBLOCK_FRAMES).chain([num_frames]) {
            let time = (start_sample + at as u64) as f64 / sr;
            file_times.push(self.file_time_at(time, clock.as_ref()));
        }
        drop(clock);
        let use_wsola = self.uses_wsola();
        if use_wsola && self.wsola.is_none() {
            self.wsola = Some(WsolaTimeStretch::new());
        }

        let mut offset = 0;
        while offset < num_frames {
            let chunk = (num_frames - offset).min(SUBBLOCK_FRAMES);
            let sub_start_t = (start_sample + offset as u64) as f64 / sr;
            let sub_end_t = (start_sample + (offset + chunk) as u64) as f64 / sr;

            if sub_end_t <= self.start_seconds || sub_start_t >= render_end_t {
                self.prev_gain = 0.0;
                offset += chunk;
                continue;
            }

            let sub_mid_t = 0.5 * (sub_start_t + sub_end_t);
            let target_gain = self.gain_at(sub_end_t, moves) as f32;
            let start_gain = if self.prev_active {
                self.prev_gain
            } else {
                self.gain_at(sub_start_t, moves) as f32
            };
            let lp_hz = self.lowpass_hz_at(sub_mid_t, moves);
            let hp_hz = self.highpass_hz_at(sub_mid_t, moves);

            // Sample dry source audio inside [start_seconds, end_seconds); emit silence during
            // post-clip tail ring-out [end_seconds, render_end_seconds) so reverb & delay decay
            // naturally without cutting dead.
            let dry_end_t = self.end_seconds();
            let t0 = file_times[offset / SUBBLOCK_FRAMES];
            let t1 = file_times[offset / SUBBLOCK_FRAMES + 1];
            let dt = (t1 - t0) / chunk as f64;

            if let Some(ref stems) = self.stems {
                let default_spec = StemMixSpec::default();
                let spec = self.stem_mix.as_ref().unwrap_or(&default_spec);
                let g_voc = db_to_linear(spec.vocals_db) as f32;
                let g_drm = db_to_linear(spec.drums_db) as f32;
                let g_bas = db_to_linear(spec.bass_db) as f32;
                let g_oth = db_to_linear(spec.other_db) as f32;
                let duck_depth_db = spec.duck_vocals_under_voice_db.abs();

                let voc_sr = stems.vocals.sample_rate.max(1) as f64;
                let drm_sr = stems.drums.sample_rate.max(1) as f64;
                let bas_sr = stems.bass.sample_rate.max(1) as f64;
                let oth_sr = stems.other.sample_rate.max(1) as f64;

                if use_wsola && self.stem_wsola.is_none() {
                    self.stem_wsola = Some(Box::new([
                        WsolaTimeStretch::new(),
                        WsolaTimeStretch::new(),
                        WsolaTimeStretch::new(),
                        WsolaTimeStretch::new(),
                    ]));
                }

                for i in 0..chunk {
                    let sample_t = (start_sample + (offset + i) as u64) as f64 / sr;
                    if sample_t < self.start_seconds || sample_t >= dry_end_t {
                        scratch_l[i] = 0.0;
                        scratch_r[i] = 0.0;
                        continue;
                    }
                    let src_t = t0 + dt * i as f64;
                    let ((vl, vr), (dl, dr), (bl, br), (ol, or)) = if use_wsola {
                        let sw = self
                            .stem_wsola
                            .as_mut()
                            .expect("stem_wsola initialized above");
                        (
                            sw[0].next_sample(&stems.vocals, src_t * voc_sr),
                            sw[1].next_sample(&stems.drums, src_t * drm_sr),
                            sw[2].next_sample(&stems.bass, src_t * bas_sr),
                            sw[3].next_sample(&stems.other, src_t * oth_sr),
                        )
                    } else {
                        (
                            stems.vocals.sample_cubic(src_t * voc_sr),
                            stems.drums.sample_cubic(src_t * drm_sr),
                            stems.bass.sample_cubic(src_t * bas_sr),
                            stems.other.sample_cubic(src_t * oth_sr),
                        )
                    };

                    let drop_g = drum_dropout_envelope(sample_t, &spec.drum_dropout_windows) as f32;
                    let voc_duck_g = if duck_depth_db > 1e-4 {
                        if let Some(key) = sidechain_key {
                            self.stem_vocal_ducker
                                .next_gain(key[offset + i], duck_depth_db)
                        } else {
                            1.0
                        }
                    } else {
                        1.0
                    };

                    scratch_l[i] =
                        vl * g_voc * voc_duck_g + dl * g_drm * drop_g + bl * g_bas + ol * g_oth;
                    scratch_r[i] =
                        vr * g_voc * voc_duck_g + dr * g_drm * drop_g + br * g_bas + or * g_oth;
                }
            } else if use_wsola {
                let wsola = self.wsola.as_mut().expect("wsola initialized above");
                for i in 0..chunk {
                    let sample_t = (start_sample + (offset + i) as u64) as f64 / sr;
                    if sample_t < self.start_seconds || sample_t >= dry_end_t {
                        scratch_l[i] = 0.0;
                        scratch_r[i] = 0.0;
                    } else {
                        let src_t = t0 + dt * i as f64;
                        let (sl, sr_val) =
                            wsola.next_sample(&self.audio, (src_t - self.audio_from) * audio_sr);
                        scratch_l[i] = sl;
                        scratch_r[i] = sr_val;
                    }
                }
            } else {
                for i in 0..chunk {
                    let sample_t = (start_sample + (offset + i) as u64) as f64 / sr;
                    if sample_t < self.start_seconds || sample_t >= dry_end_t {
                        scratch_l[i] = 0.0;
                        scratch_r[i] = 0.0;
                    } else {
                        let src_t = t0 + dt * i as f64;
                        let (sl, sr_val) = self
                            .audio
                            .sample_cubic((src_t - self.audio_from) * audio_sr);
                        scratch_l[i] = sl;
                        scratch_r[i] = sr_val;
                    }
                }
            }

            let sub_l = &mut scratch_l[..chunk];
            let sub_r = &mut scratch_r[..chunk];

            // 1. Voice cleanup chain (if enabled)
            if let Some(chain) = &mut self.voice_chain {
                chain.process_block(sub_l, sub_r);
            }

            // 2. Smooth low-pass & high-pass filters
            self.lowpass.process_subblock(sub_l, sub_r, lp_hz);
            self.highpass.process_subblock(sub_l, sub_r, hp_hz);

            // 3. Pre-fader cinema DSP rack (4-band EQ, saturation, transient shaper)
            if let Some(fx) = &mut self.fx_rack {
                fx.process_pre_fader(sub_l, sub_r);
            }

            // 4. Zipper-free ramped gain + automatic 15 ms equal-power micro-fades on raw cut
            //    boundaries (applied pre-delay/reverb so tails ring naturally past clip end).
            let max_micro = (self.duration_seconds * 0.5).min(CUT_MICRO_FADE_SECONDS);
            let micro_in = if self.fade_in_seconds == 0.0 {
                max_micro
            } else {
                0.0
            };
            let micro_out = if self.fade_out_seconds == 0.0 {
                max_micro
            } else {
                0.0
            };
            let inv_chunk = 1.0 / chunk as f32;
            for i in 0..chunk {
                let sample_t = (start_sample + (offset + i) as u64) as f64 / sr;
                if sample_t >= dry_end_t {
                    sub_l[i] = 0.0;
                    sub_r[i] = 0.0;
                    continue;
                }
                let frac = (i + 1) as f32 * inv_chunk;
                let mut g = start_gain + (target_gain - start_gain) * frac;
                if micro_in > 0.0 || micro_out > 0.0 {
                    let local = sample_t - self.start_seconds;
                    let remaining = dry_end_t - sample_t;
                    if micro_in > 0.0 && local < micro_in {
                        g *= equal_power_fade_in(local / micro_in) as f32;
                    }
                    if micro_out > 0.0 && remaining < micro_out {
                        g *= equal_power_fade_out(1.0 - (remaining / micro_out).clamp(0.0, 1.0))
                            as f32;
                    }
                }
                sub_l[i] *= g;
                sub_r[i] *= g;
            }

            // 5. Post-fader cinema DSP rack (tempo-synced delay, FDN reverb with tail ring-out,
            //    stereo width, dynamic sidechain / midrange spectral ducking).
            if let Some(fx) = &mut self.fx_rack {
                let sub_key = sidechain_key.map(|k| &k[offset..offset + chunk]);
                fx.process_post_fader(sub_l, sub_r, sub_key);
            }

            // 6. Equal-power stereo pan + accumulate (+ optional sidechain key capture).
            for i in 0..chunk {
                let ol = sub_l[i] * pan_l;
                let or = sub_r[i] * pan_r;
                mix_l[offset + i] += ol;
                mix_r[offset + i] += or;
                if let Some(ref mut key_buf) = record_key_out {
                    key_buf[offset + i] = 0.5 * (ol + or);
                }
            }

            self.prev_gain = target_gain;
            self.prev_active = true;
            offset += chunk;
        }
        self.file_times = file_times;
    }
}

/// Master bus configuration for [`AudioMixer`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MixerConfig {
    pub sample_rate: u32,
    /// Master gain in dB applied before bus compression and limiting.
    pub master_gain_db: f64,
    /// Optional gentle stereo bus compressor before the limiter.
    pub bus_compressor: BusCompressorConfig,
    /// Whether the brickwall true-peak limiter is enabled (default: `true`).
    pub limiter_enabled: bool,
    /// True-peak limiter ceiling in dBTP (default: `-1.0`).
    pub limiter_ceiling_db: f64,
}

impl Default for MixerConfig {
    fn default() -> Self {
        Self {
            sample_rate: OUTPUT_SAMPLE_RATE,
            master_gain_db: 0.0,
            bus_compressor: BusCompressorConfig::OFF,
            limiter_enabled: true,
            limiter_ceiling_db: TRUE_PEAK_TARGET_DBTP,
        }
    }
}

impl MixerConfig {
    /// Mixer config for lossy AAC export with extra inter-sample peak headroom (`-1.6 dBTP`).
    pub fn for_lossy_aac() -> Self {
        Self {
            limiter_ceiling_db: crate::LOSSY_AAC_LIMITER_CEILING_DB,
            ..Self::default()
        }
    }
}

/// Multi-track sample-accurate audio mixer supporting both pull-based real-time block rendering
/// (for live GPUI scrubbing) and streaming offline export.
#[derive(Debug, Clone)]
pub struct AudioMixer {
    config: MixerConfig,
    tracks: Vec<MixerTrack>,
    master_eq: Option<ParametricEq4Processor>,
    compressor: BusCompressor,
    limiter: TruePeakLimiter,
    expected_next_sample: Option<u64>,
    // Pre-allocated scratch buffers so real-time `render_block` never allocates on the heap.
    mix_l: Vec<f32>,
    mix_r: Vec<f32>,
    scratch_l: Vec<f32>,
    scratch_r: Vec<f32>,
    sidechain_keys: Vec<Vec<f32>>,
    auto_voice_key: Vec<f32>,
}

/// Whether nothing of a layer can be heard: at volume 0 with no volume move.
fn is_silent(layer: &Layer) -> bool {
    layer.volume <= 0.0 && !animates_volume(layer)
}

/// Files longer than this (s) are decoded only where a scene plays them. A video's sound is read
/// for the mix alone; a song is also listened to for its beat, so it is read whole while the
/// cache can keep it.
const LONG_VIDEO_SECONDS: f64 = 30.0;
const LONG_SONG_SECONDS: f64 = 300.0;

/// The sound `layer` plays in `ranges`: the whole file, or only the seconds used of a long one.
fn layer_sound(
    layer: &Layer,
    ranges: &[MediaPlaybackRange],
    path: &Path,
    cache: &DecodedClipCache,
) -> Result<ClipSound, AudioError> {
    let long = if layer.layer_type == LayerType::Video {
        LONG_VIDEO_SECONDS
    } else {
        LONG_SONG_SECONDS
    };
    if let Some(file_seconds) = cache.file_seconds(path)?.filter(|s| *s > long) {
        let unread = ClipSound {
            audio: Arc::new(StereoAudio::silence(0, cache.target_sample_rate())),
            from: 0.0,
            file_seconds,
        };
        let (from, to) = ranges
            .iter()
            .map(|range| {
                let rate = cache.target_sample_rate();
                MixerTrack::from_layer_sound(layer.clone(), *range, unread.clone(), rate, None)
                    .file_span()
            })
            .fold((f64::INFINITY, 0.0), |(a, b), (from, to)| {
                (from.min(a), to.max(b))
            });
        return cache.get_or_decode_part(path, file_seconds, (from, to));
    }
    cache.get_or_decode(path).map(ClipSound::whole)
}

/// A scene's sound, with one plain sentence for each layer whose sound is missing from it.
pub struct SceneMix {
    pub mixer: AudioMixer,
    pub problems: Vec<String>,
}

impl AudioMixer {
    /// Creates an empty mixer with `config`.
    pub fn new(config: MixerConfig) -> Self {
        let sr = config.sample_rate.max(1);
        Self {
            master_eq: None,
            compressor: BusCompressor::new(sr as f64, config.bus_compressor),
            limiter: TruePeakLimiter::new(sr, config.limiter_ceiling_db, 5.0, 50.0),
            config,
            tracks: Vec::new(),
            expected_next_sample: None,
            mix_l: vec![0.0; 4096],
            mix_r: vec![0.0; 4096],
            scratch_l: vec![0.0; SUBBLOCK_FRAMES],
            scratch_r: vec![0.0; SUBBLOCK_FRAMES],
            sidechain_keys: Vec::new(),
            auto_voice_key: Vec::new(),
        }
    }

    /// Attaches an optional 4-band parametric EQ to the master bus.
    pub fn set_master_eq(&mut self, eq: Option<ParametricEq4>) {
        let sr = self.config.sample_rate.max(1) as f64;
        self.master_eq = eq.map(|cfg| ParametricEq4Processor::new(sr, cfg));
    }

    /// Creates a mixer with default 48 kHz settings and `-1.0 dBTP` brickwall limiter.
    pub fn default_48k() -> Self {
        Self::new(MixerConfig::default())
    }

    /// Everything a scene plays, as export and the app's stage both hear it. `find` gives the
    /// file behind a layer's `src`; files are decoded through `cache`.
    pub fn from_scene(
        scene: &Scene,
        find: impl Fn(&str) -> Option<PathBuf>,
        cache: &DecodedClipCache,
        config: MixerConfig,
    ) -> SceneMix {
        Self::from_scene_with_stems(scene, find, |_| None, cache, config)
    }

    /// Same as [`Self::from_scene`], additionally attaching optional pre-separated external stem
    /// buffers per layer (supplied by Layer 4 from `kino-ml` / disk cache).
    pub fn from_scene_with_stems(
        scene: &Scene,
        find: impl Fn(&str) -> Option<PathBuf>,
        find_stems: impl Fn(&Layer) -> Option<ExternalStemBuffers>,
        cache: &DecodedClipCache,
        config: MixerConfig,
    ) -> SceneMix {
        let mut mixer = Self::new(config);
        let mut problems = Vec::new();

        for (layer, ranges) in sounding_layers(scene) {
            if is_silent(layer) {
                continue;
            }
            let read = find(&layer.src).map(|path| layer_sound(layer, &ranges, &path, cache));
            let sound = match read {
                Some(Ok(sound)) => sound,
                Some(Err(error)) => {
                    problems.push(format!(
                        "the sound of \"{}\" could not be read: {error}",
                        layer.name
                    ));
                    continue;
                }
                None => {
                    problems.push(format!(
                        "the sound of \"{}\" is missing: its file is gone",
                        layer.name
                    ));
                    continue;
                }
            };
            if sound.audio.left.is_empty() {
                continue;
            }
            let stems = find_stems(layer);
            for range in ranges {
                let mut track = MixerTrack::from_layer_sound(
                    layer.clone(),
                    range,
                    sound.clone(),
                    config.sample_rate,
                    None,
                );
                if let Some(ref s) = stems {
                    track = track.with_stems(s.clone());
                }
                mixer.add_track(track);
            }
        }

        SceneMix { mixer, problems }
    }

    /// Adds a track to the mixer.
    pub fn add_track(&mut self, track: MixerTrack) {
        self.tracks.push(track);
    }

    /// Immutable slice of scheduled tracks.
    pub fn tracks(&self) -> &[MixerTrack] {
        &self.tracks
    }

    /// Mutable slice of scheduled tracks.
    pub fn tracks_mut(&mut self) -> &mut [MixerTrack] {
        &mut self.tracks
    }

    /// Configured output sample rate in Hz.
    #[inline]
    pub fn sample_rate(&self) -> u32 {
        self.config.sample_rate
    }

    /// Active mixer configuration.
    #[inline]
    pub fn config(&self) -> MixerConfig {
        self.config
    }

    /// Updates the master bus gain in dB (useful for loudness target fitting).
    pub fn set_master_gain_db(&mut self, gain_db: f64) {
        self.config.master_gain_db = gain_db;
    }

    /// Turns the master limiter on or off (off to measure a mix's own peaks before leveling it).
    pub fn set_limiter_enabled(&mut self, enabled: bool) {
        self.config.limiter_enabled = enabled;
    }

    /// Exact look-ahead latency of the master limiter in frames (`0` when limiter is disabled).
    #[inline]
    pub fn latency_frames(&self) -> usize {
        if self.config.limiter_enabled {
            self.limiter.latency_frames()
        } else {
            0
        }
    }

    /// Total duration across all tracks in seconds (including reverb and delay tail extensions).
    pub fn total_duration_seconds(&self) -> f64 {
        self.tracks
            .iter()
            .map(MixerTrack::render_end_seconds)
            .fold(0.0_f64, f64::max)
    }

    /// Resets all stateful filters, compressor, and limiter (e.g. after seeking or scrubbing).
    pub fn reset(&mut self) {
        for track in &mut self.tracks {
            track.reset_state();
        }
        if let Some(eq) = &mut self.master_eq {
            eq.reset();
        }
        self.compressor.reset();
        self.limiter.reset();
        self.expected_next_sample = None;
    }

    /// Pull-based real-time & streaming block renderer.
    ///
    /// Renders `num_frames` stereo frames starting at `start_sample` into interleaved `out_lr`
    /// (`out_lr.len() >= num_frames * 2`). Automatically resets filter/limiter state if
    /// `start_sample` is discontinuous (scrub/seek).
    pub fn render_block(&mut self, start_sample: u64, num_frames: usize, out_lr: &mut [f32]) {
        let frames = num_frames.min(out_lr.len() / 2);
        if frames == 0 {
            return;
        }

        if self.expected_next_sample != Some(start_sample) {
            self.reset();
        }
        self.expected_next_sample = Some(start_sample.saturating_add(frames as u64));

        if self.mix_l.len() < frames {
            self.mix_l.resize(frames, 0.0);
            self.mix_r.resize(frames, 0.0);
        }
        self.mix_l[..frames].fill(0.0);
        self.mix_r[..frames].fill(0.0);

        let sr = self.config.sample_rate;
        let any_sidechain = self.tracks.iter().any(MixerTrack::needs_sidechain_key);

        if !any_sidechain {
            for track in &mut self.tracks {
                track.render_add(
                    start_sample,
                    frames,
                    sr,
                    &mut self.mix_l[..frames],
                    &mut self.mix_r[..frames],
                    &mut self.scratch_l,
                    &mut self.scratch_r,
                    None,
                    None,
                );
            }
        } else {
            let track_count = self.tracks.len();
            if self.sidechain_keys.len() < track_count {
                self.sidechain_keys.resize_with(track_count, Vec::new);
            }
            if self.auto_voice_key.len() < frames {
                self.auto_voice_key.resize(frames, 0.0);
            }
            self.auto_voice_key[..frames].fill(0.0);

            let any_voice_trigger = self
                .tracks
                .iter()
                .any(|t| !t.needs_sidechain_key() && t.is_voice_trigger);

            // Pass 1: render non-sidechain trigger/key tracks and capture their mono key buffers.
            for idx in 0..track_count {
                if self.tracks[idx].needs_sidechain_key() {
                    continue;
                }
                if self.sidechain_keys[idx].len() < frames {
                    self.sidechain_keys[idx].resize(frames, 0.0);
                }
                self.sidechain_keys[idx][..frames].fill(0.0);
                let is_auto_key = self.tracks[idx].is_voice_trigger || !any_voice_trigger;
                self.tracks[idx].render_add(
                    start_sample,
                    frames,
                    sr,
                    &mut self.mix_l[..frames],
                    &mut self.mix_r[..frames],
                    &mut self.scratch_l,
                    &mut self.scratch_r,
                    None,
                    Some(&mut self.sidechain_keys[idx][..frames]),
                );
                if is_auto_key {
                    for i in 0..frames {
                        self.auto_voice_key[i] += self.sidechain_keys[idx][i];
                    }
                }
            }

            // Pass 2: render sidechain-ducked & stem-vocal-ducked tracks keyed by target or voice bus.
            for idx in 0..track_count {
                if !self.tracks[idx].needs_sidechain_key() {
                    continue;
                }
                let src_idx = self.tracks[idx].sidechain_source_id().and_then(|src_id| {
                    self.tracks
                        .iter()
                        .position(|t| t.id == src_id && !t.needs_sidechain_key())
                });
                let key_slice: &[f32] = match src_idx {
                    Some(k_idx) => &self.sidechain_keys[k_idx][..frames],
                    None => &self.auto_voice_key[..frames],
                };
                self.tracks[idx].render_add(
                    start_sample,
                    frames,
                    sr,
                    &mut self.mix_l[..frames],
                    &mut self.mix_r[..frames],
                    &mut self.scratch_l,
                    &mut self.scratch_r,
                    Some(key_slice),
                    None,
                );
            }
        }

        if let Some(eq) = &mut self.master_eq {
            eq.process_block(&mut self.mix_l[..frames], &mut self.mix_r[..frames]);
        }

        let master_gain = db_to_linear(self.config.master_gain_db);
        let use_comp = self.compressor.is_enabled();
        let use_limiter = self.config.limiter_enabled;

        for i in 0..frames {
            let mut l = self.mix_l[i] as f64 * master_gain;
            let mut r = self.mix_r[i] as f64 * master_gain;

            if use_comp {
                (l, r) = self.compressor.process_sample(l, r);
            }
            if use_limiter {
                (l, r) = self.limiter.process_sample(l, r);
            }

            out_lr[i * 2] = l as f32;
            out_lr[i * 2 + 1] = r as f32;
        }
    }

    /// Renders `duration_seconds` offline into a latency-compensated planar [`StereoAudio`] buffer.
    ///
    /// Automatically discards the master limiter's startup look-ahead latency and flushes the
    /// matching tail so sample 0 aligns accurately to `t = 0.0`.
    pub fn render_all(&mut self, duration_seconds: f64) -> StereoAudio {
        self.render_range(0.0, duration_seconds)
    }

    /// Renders `duration_seconds` offline from `start_seconds` on, as [`Self::render_all`] renders
    /// from 0: sample 0 of the answer is the mix at `start_seconds`.
    pub fn render_range(&mut self, start_seconds: f64, duration_seconds: f64) -> StereoAudio {
        let sr = self.config.sample_rate.max(1);
        let total_frames = (duration_seconds.max(0.0) * sr as f64).round() as usize;
        if total_frames == 0 {
            return StereoAudio::silence(0, sr);
        }
        let first = (start_seconds.max(0.0) * sr as f64).round() as u64;

        self.reset();
        let latency = self.latency_frames();
        let render_frames = total_frames + latency;
        let block_frames = 4096usize;
        let mut block = vec![0.0_f32; block_frames * 2];

        let mut left = Vec::with_capacity(total_frames);
        let mut right = Vec::with_capacity(total_frames);
        let mut written_raw = 0usize;

        while written_raw < render_frames {
            let chunk = (render_frames - written_raw).min(block_frames);
            self.render_block(first + written_raw as u64, chunk, &mut block[..chunk * 2]);

            for i in 0..chunk {
                let global_idx = written_raw + i;
                if global_idx >= latency && left.len() < total_frames {
                    left.push(block[i * 2]);
                    right.push(block[i * 2 + 1]);
                }
            }
            written_raw += chunk;
        }

        StereoAudio::new(left, right, sr, sr, 2)
    }
}

/// Safe export loudness guard targeting `ceiling_db` (typically `TRUE_PEAK_TARGET_DBTP`, -1.0 dBTP).
///
/// Leaves audio untouched when peaks are already below `ceiling_db`. Otherwise runs a
/// latency-compensated [`TruePeakLimiter`] at `ceiling_db` followed by a safety ceiling clamp
/// so exported audio never overshoots `ceiling_db`. Returns the peak attenuation applied in dB
/// (0.0 or negative).
pub fn apply_true_peak_guard(audio: &mut StereoAudio, ceiling_db: f64) -> f64 {
    let ceiling = if ceiling_db.is_finite() {
        ceiling_db
    } else {
        TRUE_PEAK_TARGET_DBTP
    };
    let ceiling_lin = db_to_linear(ceiling);
    let len = audio.left.len().min(audio.right.len());
    if len == 0 || ceiling_lin <= 0.0 {
        return 0.0;
    }

    let mut max_peak = 0.0_f64;
    for i in 0..len {
        let mut l = audio.left[i] as f64;
        let mut r = audio.right[i] as f64;
        if !l.is_finite() {
            l = 0.0;
            audio.left[i] = 0.0;
        }
        if !r.is_finite() {
            r = 0.0;
            audio.right[i] = 0.0;
        }
        max_peak = max_peak.max(l.abs()).max(r.abs());
    }
    if max_peak <= ceiling_lin || !max_peak.is_finite() {
        return 0.0;
    }

    let mut limiter = TruePeakLimiter::new(audio.sample_rate.max(1), ceiling, 5.0, 50.0);
    let latency = limiter.latency_frames();
    let total = len + latency;
    let mut out_l = Vec::with_capacity(len);
    let mut out_r = Vec::with_capacity(len);

    for i in 0..total {
        let (in_l, in_r) = if i < len {
            (audio.left[i] as f64, audio.right[i] as f64)
        } else {
            (0.0, 0.0)
        };
        let (mut l, mut r) = limiter.process_sample(in_l, in_r);
        if i >= latency && out_l.len() < len {
            l = if l.is_finite() {
                l.clamp(-ceiling_lin, ceiling_lin)
            } else {
                0.0
            };
            r = if r.is_finite() {
                r.clamp(-ceiling_lin, ceiling_lin)
            } else {
                0.0
            };
            out_l.push(l as f32);
            out_r.push(r as f32);
        }
    }

    audio.left = out_l;
    audio.right = out_r;
    let ratio = ceiling_lin / max_peak;
    if ratio.is_finite() && ratio > 0.0 {
        linear_to_db(ratio).min(0.0)
    } else {
        0.0
    }
}

/// Seconds a held peak keeps its full cut on each side. An encoder's peaks sit within one of its
/// frames (21 ms) of the sound that made them.
const HOLD_SECONDS: f64 = 0.025;
/// Seconds the cut takes to come and go.
const HOLD_RAMP_SECONDS: f64 = 0.015;

/// Turns `audio` down only around the moments where `heard` (the same sound after a lossy encode,
/// from `from_seconds` of `audio` on) goes over `ceiling_db`, to `margin_db` under it there. The
/// rest keeps its level, so a few sharp clicks do not cost the whole mix its loudness. Gives the
/// deepest cut in dB, 0 when nothing was over.
pub fn hold_encoded_peaks(
    audio: &mut StereoAudio,
    heard: &StereoAudio,
    from_seconds: f64,
    ceiling_db: f64,
    margin_db: f64,
) -> f64 {
    let rate = f64::from(audio.sample_rate.max(1));
    // One number a millisecond: the cut that moment asks for, in dB.
    let step = (rate / 1000.0).round().max(1.0) as usize;
    let mut asked = vec![0.0_f64; audio.left.len() / step + 2];
    let first = (from_seconds.max(0.0) * rate).round() as usize;
    let mut detector = TruePeakDetector4x::new();
    for (index, (&l, &r)) in heard.left.iter().zip(&heard.right).enumerate() {
        let peak = linear_to_db(detector.push_and_peak(f64::from(l), f64::from(r)));
        if peak > ceiling_db
            && let Some(slot) = asked.get_mut((first + index) / step)
        {
            *slot = slot.max(peak - ceiling_db + margin_db);
        }
    }
    let deepest = asked.iter().copied().fold(0.0, f64::max);
    if deepest <= 0.0 {
        return 0.0;
    }
    let ramp = (HOLD_RAMP_SECONDS * 1000.0) as usize;
    let hold = (HOLD_SECONDS * 1000.0) as usize + ramp;
    let mut held = vec![0.0_f64; asked.len()];
    for (at, &cut) in asked.iter().enumerate().filter(|(_, cut)| **cut > 0.0) {
        let end = (at + hold + 1).min(held.len());
        for slot in &mut held[at.saturating_sub(hold)..end] {
            *slot = slot.max(cut);
        }
    }
    let cuts: Vec<f64> = (0..held.len())
        .map(|at| {
            let near = &held[at.saturating_sub(ramp)..(at + ramp + 1).min(held.len())];
            near.iter().sum::<f64>() / near.len() as f64
        })
        .collect();
    for (index, (l, r)) in audio.left.iter_mut().zip(&mut audio.right).enumerate() {
        let (at, part) = (index / step, (index % step) as f64 / step as f64);
        let cut = cuts[at] + (cuts[at + 1] - cuts[at]) * part;
        if cut > 0.0 {
            let gain = db_to_linear(-cut) as f32;
            *l *= gain;
            *r *= gain;
        }
    }
    deepest
}
