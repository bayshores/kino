//! Pure-Rust cinema audio DSP rack and WSOLA pitch-preserving time-stretch:
//! - 4-band parametric EQ (low shelf, two peaking bells, high shelf)
//! - 8-channel Householder FDN plate/room reverb with tail ring-out extension
//! - Tempo-synced stereo / ping-pong feedback delay with tone damping and tail ring-out
//! - Tape/tube soft-clipping saturation
//! - Dual-envelope transient shaper
//! - Mid-Side stereo width processor
//! - Dynamic sidechain compressor and 1-4 kHz midrange spectral vocal ducker
//! - WSOLA overlap-add pitch-preserving time-stretcher (`MediaPitch::Keep`)

use std::f64::consts::{PI, SQRT_2};

use kino_schema::{
    AudioFxRack, DelayFx, ParametricEq4, ReverbFx, SaturationFx, SidechainDuckFx, TransientShaperFx,
};

use crate::decode::StereoAudio;
use crate::dsp::{BiquadCoeffs, BiquadMode, StereoBiquad, db_to_linear, linear_to_db};

/// 4-band stereo parametric EQ: low shelf, low-mid bell, high-mid bell, high shelf.
#[derive(Debug, Clone)]
pub struct ParametricEq4Processor {
    bands: [StereoBiquad; 4],
    active: [bool; 4],
}

impl ParametricEq4Processor {
    pub fn new(sample_rate: f64, config: ParametricEq4) -> Self {
        let sr = sample_rate.max(1.0);
        let specs = [
            (BiquadMode::LowShelf, config.low_shelf),
            (BiquadMode::PeakingEq, config.low_mid),
            (BiquadMode::PeakingEq, config.high_mid),
            (BiquadMode::HighShelf, config.high_shelf),
        ];
        let mut active = [false; 4];
        let mut coeffs = [BiquadCoeffs::IDENTITY; 4];
        for (i, (mode, band)) in specs.into_iter().enumerate() {
            let gain = if band.gain_db.is_finite() {
                band.gain_db.clamp(-24.0, 24.0)
            } else {
                0.0
            };
            if gain.abs() > 1e-4 {
                let freq = if band.freq_hz.is_finite() {
                    band.freq_hz.clamp(20.0, (sr * 0.48).max(25.0))
                } else {
                    1000.0
                };
                let q = if band.q.is_finite() {
                    band.q.clamp(0.1, 18.0)
                } else {
                    1.0 / SQRT_2
                };
                coeffs[i] = BiquadCoeffs::design(mode, sr, freq, q, gain);
                active[i] = true;
            }
        }
        Self {
            bands: [
                StereoBiquad::new(coeffs[0]),
                StereoBiquad::new(coeffs[1]),
                StereoBiquad::new(coeffs[2]),
                StereoBiquad::new(coeffs[3]),
            ],
            active,
        }
    }

    pub fn reset(&mut self) {
        for band in &mut self.bands {
            band.reset();
        }
    }

    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        if !self.active.iter().any(|&a| a) {
            return;
        }
        let len = left.len().min(right.len());
        for i in 0..len {
            let mut l = left[i] as f64;
            let mut r = right[i] as f64;
            for b in 0..4 {
                if self.active[b] {
                    (l, r) = self.bands[b].process_sample(l, r);
                }
            }
            left[i] = l as f32;
            right[i] = r as f32;
        }
    }
}

/// Prime delay lengths (in samples at 48 kHz) for the 8-channel Householder FDN reverb.
const FDN_BASE_DELAYS_48K: [usize; 8] = [1487, 1699, 1933, 2179, 2447, 2753, 3089, 3463];

const FDN_IN_L: [f64; 8] = [0.45, 0.32, -0.45, -0.32, 0.45, 0.32, -0.45, -0.32];
const FDN_IN_R: [f64; 8] = [0.32, -0.45, 0.32, -0.45, -0.32, 0.45, -0.32, 0.45];

/// Algorithmic 8-channel Householder Feedback Delay Network (FDN) plate/room reverb
/// with per-line high-frequency damping, stereo pre-delay, and tail ring-out extension.
#[derive(Debug, Clone)]
pub struct FdnReverb {
    config: ReverbFx,
    mix: f64,
    damping_coeff: f64,
    lines: Vec<Vec<f64>>,
    positions: [usize; 8],
    gains: [f64; 8],
    lp_state: [f64; 8],
    pre_delay_l: Vec<f64>,
    pre_delay_r: Vec<f64>,
    pre_pos: usize,
}

impl FdnReverb {
    pub fn new(sample_rate: f64, config: ReverbFx) -> Self {
        let sr = sample_rate.max(1.0);
        let mix = config.mix.clamp(0.0, 1.0);
        let decay_s = config.decay_s.clamp(0.15, 10.0);
        let room_size = config.room_size.clamp(0.25, 2.5);
        let damping_coeff = config.damping.clamp(0.0, 1.0) * 0.68;
        let scale = (sr / 48_000.0) * room_size;

        let mut lines = Vec::with_capacity(8);
        let mut gains = [0.0_f64; 8];
        for (i, &base) in FDN_BASE_DELAYS_48K.iter().enumerate() {
            let len = ((base as f64) * scale).round().max(32.0) as usize;
            // Exact RT60 feedback gain per delay line: 10^(-3 * L / (sr * RT60)).
            gains[i] = 10.0_f64
                .powf(-3.0 * (len as f64) / (sr * decay_s))
                .clamp(0.0, 0.999);
            lines.push(vec![0.0; len]);
        }

        let pre_len = ((config.pre_delay_ms.clamp(0.0, 200.0) / 1000.0) * sr)
            .round()
            .max(1.0) as usize;

        Self {
            config,
            mix,
            damping_coeff,
            lines,
            positions: [0; 8],
            gains,
            lp_state: [0.0; 8],
            pre_delay_l: vec![0.0; pre_len],
            pre_delay_r: vec![0.0; pre_len],
            pre_pos: 0,
        }
    }

    /// Tail ring-out extension duration in seconds past the dry clip end boundary.
    pub fn tail_seconds(&self) -> f64 {
        if self.mix <= 1e-4 {
            return 0.0;
        }
        if let Some(explicit) = self.config.tail_s.filter(|v| v.is_finite() && *v >= 0.0) {
            return explicit.min(12.0);
        }
        (self.config.decay_s.clamp(0.15, 10.0) * 1.15).clamp(0.3, 8.0)
    }

    pub fn reset(&mut self) {
        for line in &mut self.lines {
            line.fill(0.0);
        }
        self.positions = [0; 8];
        self.lp_state = [0.0; 8];
        self.pre_delay_l.fill(0.0);
        self.pre_delay_r.fill(0.0);
        self.pre_pos = 0;
    }

    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.mix <= 1e-4 {
            return;
        }
        let len = left.len().min(right.len());
        let dry_gain = 1.0 - self.mix;
        let wet_gain = self.mix;
        let damp = self.damping_coeff;
        let one_minus_damp = 1.0 - damp;
        let pre_len = self.pre_delay_l.len();

        for i in 0..len {
            let in_l = left[i] as f64;
            let in_r = right[i] as f64;

            // Stereo pre-delay
            let pd_l = self.pre_delay_l[self.pre_pos];
            let pd_r = self.pre_delay_r[self.pre_pos];
            self.pre_delay_l[self.pre_pos] = in_l;
            self.pre_delay_r[self.pre_pos] = in_r;
            self.pre_pos = (self.pre_pos + 1) % pre_len;

            // Read 8 delay lines + per-line one-pole damping + RT60 gain
            let mut s = [0.0_f64; 8];
            let mut sum = 0.0_f64;
            for ch in 0..8 {
                let raw = self.lines[ch][self.positions[ch]];
                let filtered = one_minus_damp * raw + damp * self.lp_state[ch];
                self.lp_state[ch] = filtered;
                let scaled = filtered * self.gains[ch];
                s[ch] = scaled;
                sum += scaled;
            }

            // Unitary Householder feedback matrix: H(s) = s - (2/8) * sum(s)
            let mean2 = sum * 0.25;
            for ch in 0..8 {
                let fb = s[ch] - mean2 + FDN_IN_L[ch] * pd_l + FDN_IN_R[ch] * pd_r;
                let line = &mut self.lines[ch];
                let pos = self.positions[ch];
                line[pos] = fb;
                self.positions[ch] = (pos + 1) % line.len();
            }

            // Decorrelated unity-calibrated stereo wet taps
            let even = s[0] - s[2] + s[4] - s[6];
            let odd = s[1] - s[3] + s[5] - s[7];
            let wet_l = 0.65 * even + 0.35 * odd;
            let wet_r = 0.65 * odd - 0.35 * even;

            left[i] = (in_l * dry_gain + wet_l * wet_gain) as f32;
            right[i] = (in_r * dry_gain + wet_r * wet_gain) as f32;
        }
    }
}

/// Tempo-synced stereo or ping-pong feedback delay with lowpass feedback tone control
/// and automatic tail ring-out extension.
#[derive(Debug, Clone)]
pub struct StereoDelay {
    config: DelayFx,
    delay_seconds: f64,
    mix: f64,
    feedback: f64,
    ping_pong: bool,
    lp_alpha: Option<f64>,
    buf_l: Vec<f64>,
    buf_r: Vec<f64>,
    pos: usize,
    lp_l: f64,
    lp_r: f64,
}

impl StereoDelay {
    pub fn new(sample_rate: f64, config: DelayFx, scene_bpm: Option<f64>) -> Self {
        let sr = sample_rate.max(1.0);
        let delay_seconds = if let Some(beats) = config.beats.filter(|b| b.is_finite() && *b > 0.0)
        {
            let bpm = config
                .bpm
                .or(scene_bpm)
                .filter(|b| b.is_finite() && *b > 0.0)
                .unwrap_or(120.0)
                .clamp(30.0, 300.0);
            (beats * 60.0 / bpm).clamp(0.005, 2.5)
        } else {
            (config.time_ms.unwrap_or(250.0) / 1000.0).clamp(0.005, 2.5)
        };
        let delay_samples = (delay_seconds * sr).round().max(1.0) as usize;
        let lp_alpha = config.tone_hz.and_then(|hz| {
            if hz.is_finite() && hz > 20.0 && hz < sr * 0.45 {
                Some((1.0 - (-2.0 * PI * hz / sr).exp()).clamp(0.001, 1.0))
            } else {
                None
            }
        });

        Self {
            config,
            delay_seconds,
            mix: config.mix.clamp(0.0, 1.0),
            feedback: config.feedback.clamp(0.0, 0.95),
            ping_pong: config.ping_pong,
            lp_alpha,
            buf_l: vec![0.0; delay_samples],
            buf_r: vec![0.0; delay_samples],
            pos: 0,
            lp_l: 0.0,
            lp_r: 0.0,
        }
    }

    /// Configured delay tap spacing in seconds.
    pub fn delay_seconds(&self) -> f64 {
        self.delay_seconds
    }

    /// Tail ring-out extension duration in seconds past the dry clip end boundary.
    pub fn tail_seconds(&self) -> f64 {
        if self.mix <= 1e-4 {
            return 0.0;
        }
        if let Some(explicit) = self.config.tail_s.filter(|v| v.is_finite() && *v >= 0.0) {
            return explicit.min(10.0);
        }
        if self.feedback <= 1e-4 {
            return self.delay_seconds;
        }
        let repeats = (-48.0 / (20.0 * self.feedback.log10()))
            .ceil()
            .clamp(1.0, 16.0);
        (repeats * self.delay_seconds).min(6.0)
    }

    pub fn reset(&mut self) {
        self.buf_l.fill(0.0);
        self.buf_r.fill(0.0);
        self.pos = 0;
        self.lp_l = 0.0;
        self.lp_r = 0.0;
    }

    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.mix <= 1e-4 {
            return;
        }
        let len = left.len().min(right.len());
        let dry_gain = 1.0 - self.mix;
        let wet_gain = self.mix;
        let buf_len = self.buf_l.len();

        for i in 0..len {
            let in_l = left[i] as f64;
            let in_r = right[i] as f64;
            let del_l = self.buf_l[self.pos];
            let del_r = self.buf_r[self.pos];

            let (flt_l, flt_r) = if let Some(alpha) = self.lp_alpha {
                self.lp_l += alpha * (del_l - self.lp_l);
                self.lp_r += alpha * (del_r - self.lp_r);
                (self.lp_l, self.lp_r)
            } else {
                (del_l, del_r)
            };

            if self.ping_pong {
                let mono_in = 0.5 * (in_l + in_r);
                self.buf_l[self.pos] = mono_in + flt_r * self.feedback;
                self.buf_r[self.pos] = flt_l * self.feedback;
            } else {
                self.buf_l[self.pos] = in_l + flt_l * self.feedback;
                self.buf_r[self.pos] = in_r + flt_r * self.feedback;
            }
            self.pos = (self.pos + 1) % buf_len;

            left[i] = (in_l * dry_gain + del_l * wet_gain) as f32;
            right[i] = (in_r * dry_gain + del_r * wet_gain) as f32;
        }
    }
}

/// Soft-clipping analog-style saturation / warmth waveshaper with optional post-warmth lowpass.
#[derive(Debug, Clone)]
pub struct SaturationProcessor {
    drive_gain: f64,
    norm: f64,
    mix: f64,
    lp_alpha: Option<f64>,
    lp_l: f64,
    lp_r: f64,
}

impl SaturationProcessor {
    pub fn new(sample_rate: f64, config: SaturationFx) -> Self {
        let sr = sample_rate.max(1.0);
        let drive = config.drive.clamp(0.0, 1.0);
        let drive_gain = 1.0 + drive * 8.0;
        let norm = 1.0 / drive_gain.tanh().max(1e-6);
        let lp_alpha = config.tone_hz.and_then(|hz| {
            if hz.is_finite() && hz > 100.0 && hz < sr * 0.45 {
                Some((1.0 - (-2.0 * PI * hz / sr).exp()).clamp(0.001, 1.0))
            } else {
                None
            }
        });
        Self {
            drive_gain,
            norm,
            mix: config.mix.clamp(0.0, 1.0),
            lp_alpha,
            lp_l: 0.0,
            lp_r: 0.0,
        }
    }

    pub fn reset(&mut self) {
        self.lp_l = 0.0;
        self.lp_r = 0.0;
    }

    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.mix <= 1e-4 || self.drive_gain <= 1.0001 {
            return;
        }
        let len = left.len().min(right.len());
        let dry_gain = 1.0 - self.mix;
        for i in 0..len {
            let xl = left[i] as f64;
            let xr = right[i] as f64;
            let mut wl = (xl * self.drive_gain).tanh() * self.norm;
            let mut wr = (xr * self.drive_gain).tanh() * self.norm;
            if let Some(alpha) = self.lp_alpha {
                self.lp_l += alpha * (wl - self.lp_l);
                self.lp_r += alpha * (wr - self.lp_r);
                wl = self.lp_l;
                wr = self.lp_r;
            }
            left[i] = (xl * dry_gain + wl * self.mix) as f32;
            right[i] = (xr * dry_gain + wr * self.mix) as f32;
        }
    }
}

/// Dual-envelope transient shaper controlling punch (`attack`) and body (`sustain`).
#[derive(Debug, Clone)]
pub struct TransientShaper {
    attack: f64,
    sustain: f64,
    fast_att: f64,
    fast_rel: f64,
    slow_att: f64,
    slow_rel: f64,
    gain_smooth: f64,
    fast_env: f64,
    slow_env: f64,
    current_gain: f64,
}

impl TransientShaper {
    pub fn new(sample_rate: f64, config: TransientShaperFx) -> Self {
        let sr = sample_rate.max(1.0);
        Self {
            attack: config.attack.clamp(-1.0, 1.0),
            sustain: config.sustain.clamp(-1.0, 1.0),
            fast_att: (-1.0 / (0.001 * sr)).exp(),
            fast_rel: (-1.0 / (0.025 * sr)).exp(),
            slow_att: (-1.0 / (0.025 * sr)).exp(),
            slow_rel: (-1.0 / (0.180 * sr)).exp(),
            gain_smooth: (-1.0 / (0.002 * sr)).exp(),
            fast_env: 0.0,
            slow_env: 0.0,
            current_gain: 1.0,
        }
    }

    pub fn reset(&mut self) {
        self.fast_env = 0.0;
        self.slow_env = 0.0;
        self.current_gain = 1.0;
    }

    pub fn process_block(&mut self, left: &mut [f32], right: &mut [f32]) {
        if self.attack.abs() <= 1e-4 && self.sustain.abs() <= 1e-4 {
            return;
        }
        let len = left.len().min(right.len());
        for i in 0..len {
            let l = left[i] as f64;
            let r = right[i] as f64;
            let peak = l.abs().max(r.abs());

            let fc = if peak > self.fast_env {
                self.fast_att
            } else {
                self.fast_rel
            };
            self.fast_env = fc * self.fast_env + (1.0 - fc) * peak;

            let sc = if peak > self.slow_env {
                self.slow_att
            } else {
                self.slow_rel
            };
            self.slow_env = sc * self.slow_env + (1.0 - sc) * peak;

            let diff = ((self.fast_env - self.slow_env) / (self.slow_env + 0.02)).clamp(-1.0, 2.0);
            let target_gain = if diff > 0.0 {
                (1.0 + self.attack * diff * 0.9).clamp(0.25, 2.5)
            } else {
                (1.0 + self.sustain * (-diff).min(1.0) * 0.7).clamp(0.25, 2.5)
            };
            self.current_gain =
                self.gain_smooth * self.current_gain + (1.0 - self.gain_smooth) * target_gain;

            left[i] = (l * self.current_gain) as f32;
            right[i] = (r * self.current_gain) as f32;
        }
    }
}

/// Mid-Side stereo width processor (`0.0` = mono, `1.0` = natural, `2.0` = wide).
#[derive(Debug, Clone, Copy)]
pub struct StereoWidthProcessor {
    width: f64,
}

impl StereoWidthProcessor {
    pub fn new(width: f64) -> Self {
        Self {
            width: width.clamp(0.0, 2.0),
        }
    }

    pub fn process_block(&self, left: &mut [f32], right: &mut [f32]) {
        if (self.width - 1.0).abs() <= 1e-4 {
            return;
        }
        let len = left.len().min(right.len());
        for i in 0..len {
            let l = left[i] as f64;
            let r = right[i] as f64;
            let mid = 0.5 * (l + r);
            let side = 0.5 * (l - r) * self.width;
            left[i] = (mid + side) as f32;
            right[i] = (mid - side) as f32;
        }
    }
}

/// True dynamic sidechain compressor with 1-4 kHz midrange spectral vocal ducking.
///
/// When `midrange_only` is true, dynamically dips a zipper-free peaking EQ centered on the
/// configured `[mid_low_hz, mid_high_hz]` band (default 1-4 kHz) in response to the external
/// voice/trigger envelope while keeping sub-bass (<150 Hz) and high air intact.
#[derive(Debug, Clone)]
pub struct SidechainDucker {
    config: SidechainDuckFx,
    sample_rate: f64,
    center_hz: f64,
    q: f64,
    attack_coeff: f64,
    release_coeff: f64,
    env_sq: f64,
    current_gr_db: f64,
    current_coeffs: BiquadCoeffs,
    mid_eq: StereoBiquad,
}

impl SidechainDucker {
    pub fn new(sample_rate: f64, config: SidechainDuckFx) -> Self {
        let sr = sample_rate.max(1.0);
        let lo = config.mid_low_hz.clamp(100.0, 8000.0);
        let hi = config.mid_high_hz.clamp(lo + 50.0, 16_000.0);
        let center_hz = (lo * hi).sqrt();
        let q = (center_hz / (hi - lo)).clamp(0.4, 4.0);
        let attack_s = (config.attack_ms / 1000.0).clamp(0.0005, 0.25);
        let release_s = (config.release_ms / 1000.0).clamp(0.005, 2.0);
        Self {
            config,
            sample_rate: sr,
            center_hz,
            q,
            attack_coeff: (-1.0 / (attack_s * sr)).exp(),
            release_coeff: (-1.0 / (release_s * sr)).exp(),
            env_sq: 0.0,
            current_gr_db: 0.0,
            current_coeffs: BiquadCoeffs::IDENTITY,
            mid_eq: StereoBiquad::new(BiquadCoeffs::IDENTITY),
        }
    }

    pub fn source_layer_id(&self) -> Option<&str> {
        self.config.source_layer_id.as_deref()
    }

    pub fn reset(&mut self) {
        self.env_sq = 0.0;
        self.current_gr_db = 0.0;
        self.current_coeffs = BiquadCoeffs::IDENTITY;
        self.mid_eq.reset();
    }

    /// Processes one sub-block of stereo audio keyed by the mono sidechain trigger `key`.
    pub fn process_subblock(&mut self, left: &mut [f32], right: &mut [f32], key: &[f32]) {
        let len = left.len().min(right.len()).min(key.len());
        if len == 0 {
            return;
        }
        let start_gr_db = self.current_gr_db;
        let ratio = self.config.ratio.max(1.0);
        let thresh = self.config.threshold_db;
        let max_red = self.config.max_reduction_db.abs();

        // Advance RMS envelope detector across the sub-block.
        for &k in &key[..len] {
            let energy = (k as f64) * (k as f64);
            let c = if energy > self.env_sq {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.env_sq = c * self.env_sq + (1.0 - c) * energy;
            let key_db = linear_to_db(self.env_sq.sqrt());
            let target_gr = if key_db > thresh {
                let over = key_db - thresh;
                (-(over * (1.0 - 1.0 / ratio))).max(-max_red)
            } else {
                0.0
            };
            let sc = if target_gr < self.current_gr_db {
                self.attack_coeff
            } else {
                self.release_coeff
            };
            self.current_gr_db = sc * self.current_gr_db + (1.0 - sc) * target_gr;
        }

        let end_gr_db = self.current_gr_db;
        if start_gr_db.abs() < 1e-4 && end_gr_db.abs() < 1e-4 {
            self.current_coeffs = BiquadCoeffs::IDENTITY;
            return;
        }

        let inv_len = 1.0 / len as f64;
        if self.config.midrange_only {
            let target_coeffs = BiquadCoeffs::design(
                BiquadMode::PeakingEq,
                self.sample_rate,
                self.center_hz,
                self.q,
                end_gr_db,
            );
            let start_coeffs = self.current_coeffs;
            let fb_mix = self.config.fullband_mix.clamp(0.0, 1.0);
            for i in 0..len {
                let t = (i + 1) as f64 * inv_len;
                let coeffs = BiquadCoeffs {
                    b0: start_coeffs.b0 + (target_coeffs.b0 - start_coeffs.b0) * t,
                    b1: start_coeffs.b1 + (target_coeffs.b1 - start_coeffs.b1) * t,
                    b2: start_coeffs.b2 + (target_coeffs.b2 - start_coeffs.b2) * t,
                    a1: start_coeffs.a1 + (target_coeffs.a1 - start_coeffs.a1) * t,
                    a2: start_coeffs.a2 + (target_coeffs.a2 - start_coeffs.a2) * t,
                };
                self.mid_eq.set_coeffs(coeffs);
                let (mut l, mut r) = self.mid_eq.process_sample(left[i] as f64, right[i] as f64);
                if fb_mix > 1e-4 {
                    let gr = start_gr_db + (end_gr_db - start_gr_db) * t;
                    let gain = db_to_linear(gr * fb_mix);
                    l *= gain;
                    r *= gain;
                }
                left[i] = l as f32;
                right[i] = r as f32;
            }
            self.current_coeffs = target_coeffs;
        } else {
            for i in 0..len {
                let t = (i + 1) as f64 * inv_len;
                let gr = start_gr_db + (end_gr_db - start_gr_db) * t;
                let gain = db_to_linear(gr) as f32;
                left[i] *= gain;
                right[i] *= gain;
            }
        }
    }
}

/// Complete per-track cinema DSP rack compiled from `kino_schema::AudioFxRack`.
#[derive(Debug, Clone)]
pub struct TrackFxRack {
    eq: Option<ParametricEq4Processor>,
    saturation: Option<SaturationProcessor>,
    transient: Option<TransientShaper>,
    delay: Option<StereoDelay>,
    reverb: Option<FdnReverb>,
    stereo_width: Option<StereoWidthProcessor>,
    sidechain: Option<SidechainDucker>,
}

impl TrackFxRack {
    pub fn new(sample_rate: f64, config: &AudioFxRack, scene_bpm: Option<f64>) -> Self {
        Self {
            eq: config
                .eq
                .map(|eq| ParametricEq4Processor::new(sample_rate, eq)),
            saturation: config
                .saturation
                .map(|sat| SaturationProcessor::new(sample_rate, sat)),
            transient: config
                .transient
                .map(|tr| TransientShaper::new(sample_rate, tr)),
            delay: config
                .delay
                .map(|del| StereoDelay::new(sample_rate, del, scene_bpm)),
            reverb: config.reverb.map(|rev| FdnReverb::new(sample_rate, rev)),
            stereo_width: config.stereo_width.map(StereoWidthProcessor::new),
            sidechain: config
                .sidechain
                .clone()
                .map(|sc| SidechainDucker::new(sample_rate, sc)),
        }
    }

    /// Maximum tail ring-out duration (seconds) required past clip end for reverb and delay.
    pub fn tail_seconds(&self) -> f64 {
        let rev_tail = self.reverb.as_ref().map_or(0.0, FdnReverb::tail_seconds);
        let del_tail = self.delay.as_ref().map_or(0.0, StereoDelay::tail_seconds);
        rev_tail.max(del_tail)
    }

    pub fn has_sidechain(&self) -> bool {
        self.sidechain.is_some()
    }

    pub fn sidechain_source_id(&self) -> Option<&str> {
        self.sidechain
            .as_ref()
            .and_then(SidechainDucker::source_layer_id)
    }

    pub fn reset(&mut self) {
        if let Some(eq) = &mut self.eq {
            eq.reset();
        }
        if let Some(sat) = &mut self.saturation {
            sat.reset();
        }
        if let Some(tr) = &mut self.transient {
            tr.reset();
        }
        if let Some(del) = &mut self.delay {
            del.reset();
        }
        if let Some(rev) = &mut self.reverb {
            rev.reset();
        }
        if let Some(sc) = &mut self.sidechain {
            sc.reset();
        }
    }

    /// Pre-fader insert processing applied to the dry clip signal before track volume/fades.
    pub fn process_pre_fader(&mut self, left: &mut [f32], right: &mut [f32]) {
        if let Some(eq) = &mut self.eq {
            eq.process_block(left, right);
        }
        if let Some(sat) = &mut self.saturation {
            sat.process_block(left, right);
        }
        if let Some(tr) = &mut self.transient {
            tr.process_block(left, right);
        }
    }

    /// Post-fader time-based and spatial FX (delay, FDN reverb, stereo width, sidechain ducking).
    /// Runs past clip end so reverb and delay tails ring out naturally.
    pub fn process_post_fader(
        &mut self,
        left: &mut [f32],
        right: &mut [f32],
        sidechain_key: Option<&[f32]>,
    ) {
        if let Some(del) = &mut self.delay {
            del.process_block(left, right);
        }
        if let Some(rev) = &mut self.reverb {
            rev.process_block(left, right);
        }
        if let Some(sw) = &self.stereo_width {
            sw.process_block(left, right);
        }
        if let (Some(sc), Some(key)) = (&mut self.sidechain, sidechain_key) {
            sc.process_subblock(left, right, key);
        }
    }
}

// ---------------------------------------------------------------- WSOLA Pitch-Preserving Time-Stretch

/// WSOLA analysis/synthesis window size in samples (~32 ms at 48 kHz).
const WSOLA_WIN: usize = 1536;
/// WSOLA synthesis hop size (50% overlap -> exact COLA = 1.0 with periodic Hann window).
const WSOLA_HOP: usize = WSOLA_WIN / 2;
/// WSOLA waveform-similarity search radius in samples (+/- 8 ms at 48 kHz).
const WSOLA_SEARCH: isize = 384;

/// Real-time & offline streaming WSOLA (Waveform Similarity Overlap-Add) pitch-preserving
/// time-stretcher so `MediaPitch::Keep` preserves original pitch during speed changes and ramps.
#[derive(Debug, Clone)]
pub struct WsolaTimeStretch {
    hann: Vec<f32>,
    out_l: Vec<f32>,
    out_r: Vec<f32>,
    ready_l: Vec<f32>,
    ready_r: Vec<f32>,
    read_idx: usize,
    prev_grain_pos: Option<f64>,
}

impl Default for WsolaTimeStretch {
    fn default() -> Self {
        Self::new()
    }
}

impl WsolaTimeStretch {
    pub fn new() -> Self {
        // Periodic Hann window guarantees hann[n] + hann[n + WSOLA_HOP] == 1.0 identically.
        let hann: Vec<f32> = (0..WSOLA_WIN)
            .map(|n| (0.5 * (1.0 - (2.0 * PI * n as f64 / WSOLA_WIN as f64).cos())) as f32)
            .collect();
        Self {
            hann,
            out_l: vec![0.0; WSOLA_WIN],
            out_r: vec![0.0; WSOLA_WIN],
            ready_l: vec![0.0; WSOLA_HOP],
            ready_r: vec![0.0; WSOLA_HOP],
            read_idx: WSOLA_HOP,
            prev_grain_pos: None,
        }
    }

    pub fn reset(&mut self) {
        self.out_l.fill(0.0);
        self.out_r.fill(0.0);
        self.ready_l.fill(0.0);
        self.ready_r.fill(0.0);
        self.read_idx = WSOLA_HOP;
        self.prev_grain_pos = None;
    }

    /// Reads the next stereo output sample, synthesizing a new overlap-added grain whenever
    /// the current synthesis hop is exhausted. `target_src_sample` is the ideal analysis cursor
    /// (in source samples) at the current output sample timestamp.
    #[inline]
    pub fn next_sample(&mut self, audio: &StereoAudio, target_src_sample: f64) -> (f32, f32) {
        if self.read_idx >= WSOLA_HOP {
            self.synthesize_hop(audio, target_src_sample);
        }
        let l = self.ready_l[self.read_idx];
        let r = self.ready_r[self.read_idx];
        self.read_idx += 1;
        (l, r)
    }

    fn synthesize_hop(&mut self, audio: &StereoAudio, target_src_sample: f64) {
        let len = audio.len();
        if len == 0 {
            self.ready_l.fill(0.0);
            self.ready_r.fill(0.0);
            self.read_idx = 0;
            return;
        }

        let target = target_src_sample.max(0.0);
        let best_pos = match self.prev_grain_pos {
            None => target,
            Some(prev_pos) => {
                let natural = prev_pos + WSOLA_HOP as f64;
                let natural_idx = natural.round() as isize;
                let target_idx = target.round() as isize;
                let delta = best_wsola_offset(audio, natural_idx, target_idx);
                (target + delta as f64).max(0.0)
            }
        };

        // Overlap-add Hann-windowed stereo grain from `best_pos`.
        let int_pos = best_pos.floor() as usize;
        let frac = best_pos - int_pos as f64;
        if frac.abs() < 1e-6 && int_pos + WSOLA_WIN <= len {
            let src_l = &audio.left[int_pos..int_pos + WSOLA_WIN];
            let src_r = &audio.right[int_pos..int_pos + WSOLA_WIN];
            for n in 0..WSOLA_WIN {
                let w = self.hann[n];
                self.out_l[n] += src_l[n] * w;
                self.out_r[n] += src_r[n] * w;
            }
        } else {
            for n in 0..WSOLA_WIN {
                let (sl, sr) = audio.sample_cubic(best_pos + n as f64);
                let w = self.hann[n];
                self.out_l[n] += sl * w;
                self.out_r[n] += sr * w;
            }
        }

        // First grain has no prior half-window overlap, so normalize its fade-in gracefully
        // without scaling distortion after the first hop.
        self.ready_l.copy_from_slice(&self.out_l[..WSOLA_HOP]);
        self.ready_r.copy_from_slice(&self.out_r[..WSOLA_HOP]);

        // Shift the second half of the overlap-add buffer into the first half.
        self.out_l.copy_within(WSOLA_HOP..WSOLA_WIN, 0);
        self.out_r.copy_within(WSOLA_HOP..WSOLA_WIN, 0);
        self.out_l[WSOLA_HOP..WSOLA_WIN].fill(0.0);
        self.out_r[WSOLA_HOP..WSOLA_WIN].fill(0.0);

        self.read_idx = 0;
        self.prev_grain_pos = Some(best_pos);
    }
}

/// Coarse-to-fine normalized cross-correlation search to find the phase-aligned analysis offset.
fn best_wsola_offset(audio: &StereoAudio, natural_idx: isize, target_idx: isize) -> isize {
    let len = audio.len() as isize;
    if natural_idx < 0 || natural_idx + WSOLA_HOP as isize > len {
        return 0;
    }

    let corr = |cand_start: isize, stride: usize| -> f64 {
        if cand_start < 0 || cand_start + WSOLA_HOP as isize > len {
            return f64::NEG_INFINITY;
        }
        let n0 = natural_idx as usize;
        let c0 = cand_start as usize;
        let mut dot = 0.0_f64;
        let mut norm_a = 0.0_f64;
        let mut norm_b = 0.0_f64;
        let mut k = 0;
        while k < WSOLA_HOP {
            let a = 0.5 * (audio.left[n0 + k] as f64 + audio.right[n0 + k] as f64);
            let b = 0.5 * (audio.left[c0 + k] as f64 + audio.right[c0 + k] as f64);
            dot += a * b;
            norm_a += a * a;
            norm_b += b * b;
            k += stride;
        }
        let denom = (norm_a * norm_b).sqrt();
        if denom <= 1e-12 { 0.0 } else { dot / denom }
    };

    // Coarse search (step 4, stride 2)
    let mut best_delta = 0isize;
    let mut best_score = f64::NEG_INFINITY;
    let mut d = -WSOLA_SEARCH;
    while d <= WSOLA_SEARCH {
        let s = corr(target_idx + d, 2);
        if s > best_score {
            best_score = s;
            best_delta = d;
        }
        d += 4;
    }

    // Fine refinement (+/- 4 samples around coarse peak, stride 1)
    let fine_lo = (best_delta - 4).max(-WSOLA_SEARCH);
    let fine_hi = (best_delta + 4).min(WSOLA_SEARCH);
    best_score = f64::NEG_INFINITY;
    for fd in fine_lo..=fine_hi {
        let s = corr(target_idx + fd, 1);
        if s > best_score {
            best_score = s;
            best_delta = fd;
        }
    }

    best_delta
}

/// Offline convenience helper that time-stretches `audio` by playback `speed` while preserving
/// original pitch via WSOLA overlap-add.
pub fn time_stretch_wsola(audio: &StereoAudio, speed: f64) -> StereoAudio {
    let speed = speed.clamp(0.1, 8.0);
    if audio.is_empty() || (speed - 1.0).abs() < 1e-4 {
        return audio.clone();
    }
    let out_frames = ((audio.len() as f64) / speed).round().max(1.0) as usize;
    let mut left = Vec::with_capacity(out_frames);
    let mut right = Vec::with_capacity(out_frames);
    let mut wsola = WsolaTimeStretch::new();

    for i in 0..out_frames {
        let target_src = i as f64 * speed;
        let (l, r) = wsola.next_sample(audio, target_src);
        left.push(l);
        right.push(r);
    }

    StereoAudio::new(
        left,
        right,
        audio.sample_rate,
        audio.source_sample_rate,
        audio.source_channels,
    )
}
