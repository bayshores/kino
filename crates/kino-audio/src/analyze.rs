//! In-process EBU R128 loudness & true-peak metering (`ebur128`), waveform `.peaks` extraction,
//! and multi-band `.bands` energy & onset envelopes compatible with kino media sidecars.

use std::f64::consts::PI;

use ebur128::{EbuR128, Mode};
use kino_audio_plan::beats::fft;
use kino_audio_plan::{LoudnessCurve, WaveformPeaks};
use serde::{Deserialize, Serialize};

use crate::decode::StereoAudio;
use crate::{
    AudioError, LOUDNESS_BROADCAST, LOUDNESS_PODCAST, LOUDNESS_WEB, TRUE_PEAK_TARGET_DBTP,
};

/// Schema version matching `engine/audioPeaks.js` (`AUDIO_PEAK_VERSION`).
pub const AUDIO_PEAK_VERSION: u32 = 2;
/// Default waveform peak bins per second (`AUDIO_PEAKS_PER_SECOND`).
pub const AUDIO_PEAKS_PER_SECOND: usize = 100;
/// Maximum waveform peak bins kept per file (`MAX_AUDIO_PEAKS`).
pub const MAX_AUDIO_PEAKS: usize = 120_000;

/// Schema version matching `engine/audioLevels.js` (`AUDIO_LEVELS_VERSION`).
pub const AUDIO_LEVELS_VERSION: u32 = 3;
/// Default multi-band envelope sample rate in frames per second (`LEVELS_PER_SECOND`).
pub const LEVELS_PER_SECOND: usize = 30;

const BAND_FFT_FRAME: usize = 1024;
const BAND_RANGE_DB: f64 = 48.0;
const BAND_STRONG_SHARE: f64 = 0.02;
const BAND_HIT_FLOOR: f64 = 0.1;

/// Maximum plain loudness boost in dB (`MAX_GAIN_DB` in `backend/audio-levels.mjs`).
pub const MAX_GAIN_DB: f64 = 20.0;
/// Maximum sustained limiting in dB before loudness gain holds (`MAX_LIMITING_DB`).
pub const MAX_LIMITING_DB: f64 = 6.0;

#[inline]
fn round1(value: f64) -> f64 {
    (value * 10.0).round() / 10.0
}

#[inline]
fn round3(value: f64) -> f64 {
    (value * 1000.0).round() / 1000.0
}

#[inline]
fn valid_lufs(value: f64) -> Option<f64> {
    if value.is_finite() && value > -70.0 {
        Some(value)
    } else {
        None
    }
}

/// One 0.1 s sample point along an EBU R128 loudness curve.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoudnessPoint {
    /// Timestamp in seconds from start of audio.
    pub t: f64,
    /// Momentary loudness (400 ms window) in LUFS, or `None` when silent.
    pub momentary_lufs: Option<f64>,
    /// Short-term loudness (3 s window) in LUFS, or `None` when silent.
    pub short_term_lufs: Option<f64>,
    /// True peak within this 0.1 s block in dBTP, or `None` when silent.
    pub true_peak_dbtp: Option<f64>,
}

/// Full EBU R128 / ITU-R BS.1770 loudness and true-peak measurement report.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LoudnessReport {
    /// Duration of the analyzed audio in seconds.
    pub duration_seconds: f64,
    /// Integrated loudness (I) in LUFS, or `None` when silent or shorter than 0.4 s.
    pub integrated_lufs: Option<f64>,
    /// Loudness range (LRA) in LU, or `None` when silent or shorter than 3.9 s.
    pub loudness_range_lu: Option<f64>,
    /// Maximum true peak across channels in dBTP, or `None` when silent.
    pub true_peak_dbtp: Option<f64>,
    /// Maximum momentary loudness (400 ms) in LUFS.
    pub max_momentary_lufs: Option<f64>,
    /// Maximum short-term loudness (3 s) in LUFS.
    pub max_short_term_lufs: Option<f64>,
    /// Timestamp in seconds where the running true peak first came within 0.1 dB of its maximum.
    pub loudest_at_seconds: Option<f64>,
    /// 0.1 s resolution momentary/short-term/true-peak curve.
    pub curve: Vec<LoudnessPoint>,
}

impl LoudnessReport {
    /// Converts the momentary curve into a `kino_audio_plan::LoudnessCurve` (`<file>.lufs`)
    /// so `duck_audio`, `voice_leveling`, and `fit_music` can consume it directly.
    pub fn to_loudness_curve(&self) -> LoudnessCurve {
        LoudnessCurve {
            step: 0.1,
            momentary: self
                .curve
                .iter()
                .map(|pt| pt.momentary_lufs.map(round1))
                .collect(),
        }
    }
}

/// Measures EBU R128 integrated loudness (I), short-term curve (S), momentary curve (M),
/// loudness range (LRA), and 4x oversampled true peak (dBTP) completely in-process.
pub fn analyze_loudness(audio: &StereoAudio) -> Result<LoudnessReport, AudioError> {
    let duration_seconds = audio.duration_seconds();
    if audio.is_empty() || audio.sample_rate == 0 {
        return Ok(LoudnessReport {
            duration_seconds,
            integrated_lufs: None,
            loudness_range_lu: None,
            true_peak_dbtp: None,
            max_momentary_lufs: None,
            max_short_term_lufs: None,
            loudest_at_seconds: None,
            curve: Vec::new(),
        });
    }

    let mode = Mode::M | Mode::S | Mode::I | Mode::LRA | Mode::TRUE_PEAK;
    let mut meter = EbuR128::new(2, audio.sample_rate, mode)
        .map_err(|e| AudioError::Audio(format!("failed to initialize ebur128 meter: {e}")))?;

    let step_frames = ((audio.sample_rate as usize) + 5) / 10; // 100 ms blocks
    let step_frames = step_frames.max(1);
    let total_frames = audio.len();

    let mut curve = Vec::with_capacity((total_frames / step_frames) + 1);
    let mut running_peaks: Vec<(f64, f64)> = Vec::new();
    let mut max_momentary: Option<f64> = None;
    let mut max_short_term: Option<f64> = None;

    let mut start = 0usize;
    while start < total_frames {
        let end = (start + step_frames).min(total_frames);
        let planes: [&[f32]; 2] = [&audio.left[start..end], &audio.right[start..end]];
        meter
            .add_frames_planar_f32(&planes)
            .map_err(|e| AudioError::Audio(format!("ebur128 add_frames failed: {e}")))?;

        let t = round1(start as f64 / audio.sample_rate as f64);
        let momentary = meter.loudness_momentary().ok().and_then(valid_lufs);
        let short_term = meter.loudness_shortterm().ok().and_then(valid_lufs);

        if let Some(m) = momentary {
            max_momentary = Some(max_momentary.map_or(m, |cur| cur.max(m)));
        }
        if let Some(s) = short_term {
            max_short_term = Some(max_short_term.map_or(s, |cur| cur.max(s)));
        }

        let block_tp_l = meter.prev_true_peak(0).unwrap_or(0.0);
        let block_tp_r = meter.prev_true_peak(1).unwrap_or(0.0);
        let block_tp = block_tp_l.max(block_tp_r);
        let block_tp_db = if block_tp > 0.0 && block_tp.is_finite() {
            Some(round1(20.0 * block_tp.log10()))
        } else {
            None
        };

        let cum_tp = meter
            .true_peak(0)
            .unwrap_or(0.0)
            .max(meter.true_peak(1).unwrap_or(0.0));
        running_peaks.push((t, cum_tp));

        curve.push(LoudnessPoint {
            t,
            momentary_lufs: momentary.map(round1),
            short_term_lufs: short_term.map(round1),
            true_peak_dbtp: block_tp_db,
        });

        start = end;
    }

    let integrated_lufs = meter.loudness_global().ok().and_then(valid_lufs);
    let loudness_range_lu = if integrated_lufs.is_some() && duration_seconds >= 3.9 {
        meter
            .loudness_range()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.0)
            .map(round1)
    } else {
        None
    };

    let peak_lin = meter
        .true_peak(0)
        .unwrap_or(0.0)
        .max(meter.true_peak(1).unwrap_or(0.0));
    let true_peak_dbtp = if peak_lin > 0.0 && peak_lin.is_finite() {
        Some(20.0 * peak_lin.log10())
    } else {
        None
    };

    let loudest_at_seconds = if peak_lin > 0.0 {
        let thresh = peak_lin * 10.0_f64.powf(-0.1 / 20.0);
        running_peaks
            .iter()
            .find(|(_, p)| *p >= thresh)
            .map(|(t, _)| *t)
    } else {
        None
    };

    Ok(LoudnessReport {
        duration_seconds,
        integrated_lufs,
        loudness_range_lu,
        true_peak_dbtp,
        max_momentary_lufs: max_momentary.map(round1),
        max_short_term_lufs: max_short_term.map(round1),
        loudest_at_seconds,
        curve,
    })
}

/// Platform or custom integrated loudness target.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum LoudnessTarget {
    /// `-14.0 LUFS` (web / YouTube / social default).
    Web,
    /// `-16.0 LUFS` (podcast / spoken word).
    Podcast,
    /// `-23.0 LUFS` (EBU R128 broadcast).
    Broadcast,
    /// Custom target clamped to kino's `-30.0..=-6.0 LUFS` range.
    Custom(f64),
    /// Preserve the mix's own loudness.
    Off,
}

impl LoudnessTarget {
    pub fn target_lufs(self) -> Option<f64> {
        match self {
            Self::Web => Some(LOUDNESS_WEB),
            Self::Podcast => Some(LOUDNESS_PODCAST),
            Self::Broadcast => Some(LOUDNESS_BROADCAST),
            Self::Custom(v) if v.is_finite() => Some(v.clamp(-30.0, -6.0)),
            Self::Custom(_) | Self::Off => None,
        }
    }
}

/// Result of computing a constant master loudness gain for a mix.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LoudnessGainPlan {
    pub target_lufs: f64,
    pub gain_db: f64,
    pub capped: bool,
    pub held_by_peak: bool,
}

/// Computes a single constant gain (dB) that brings `report` to `target` without exceeding
/// `MAX_GAIN_DB` (+20 dB) or pushing the true peak more than `MAX_LIMITING_DB` (6 dB) above `-1 dBTP`.
pub fn plan_loudness_gain(
    report: &LoudnessReport,
    target: LoudnessTarget,
) -> Option<LoudnessGainPlan> {
    let target_lufs = target.target_lufs()?;
    let integrated = report.integrated_lufs?;
    let true_peak = report.true_peak_dbtp?;

    let wanted = target_lufs - integrated;
    let top = wanted.min(MAX_GAIN_DB);
    let headroom = TRUE_PEAK_TARGET_DBTP + MAX_LIMITING_DB - true_peak;
    let gain_db = round1(top.min(headroom));

    Some(LoudnessGainPlan {
        target_lufs,
        gain_db,
        capped: wanted > MAX_GAIN_DB,
        held_by_peak: headroom < top,
    })
}

/// Waveform peak sidecar payload matching `engine/audioPeaks.js` and `backend/audio-peaks.mjs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioPeaksSidecar {
    pub version: u32,
    pub available: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub duration: f64,
    pub seconds_per_peak: f64,
    pub peaks: Vec<f32>,
}

impl AudioPeaksSidecar {
    /// Creates an unavailable placeholder sidecar matching kino's `.peaks` format.
    pub fn unavailable(reason: impl Into<String>) -> Self {
        Self {
            version: AUDIO_PEAK_VERSION,
            available: false,
            reason: Some(reason.into()),
            duration: 0.0,
            seconds_per_peak: 1.0 / AUDIO_PEAKS_PER_SECOND as f64,
            peaks: Vec::new(),
        }
    }

    /// Validates sidecar invariants (matching `validAudioPeaks` in `engine/audioPeaks.js`).
    pub fn is_valid(&self) -> bool {
        self.version == AUDIO_PEAK_VERSION
            && self.duration.is_finite()
            && self.duration >= 0.0
            && self.seconds_per_peak.is_finite()
            && self.seconds_per_peak > 0.0
            && self.peaks.len() <= MAX_AUDIO_PEAKS
            && (!self.available || (self.duration > 0.0 && !self.peaks.is_empty()))
            && self
                .peaks
                .iter()
                .all(|&p| p.is_finite() && (0.0..=1.0).contains(&p))
    }

    /// Converts to `kino_audio_plan::WaveformPeaks` for `place_sounds` / transient lookup.
    pub fn to_plan_peaks(&self) -> WaveformPeaks {
        WaveformPeaks {
            peaks: self.peaks.iter().map(|&p| p as f64).collect(),
            seconds_per_peak: self.seconds_per_peak,
        }
    }
}

/// On-disk `.peaks` JSON wrapper (`{ "data": ..., "retryAt": 0 }`) written by `backend/audio-peaks.mjs`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioPeaksEnvelope {
    pub data: AudioPeaksSidecar,
    pub retry_at: u64,
}

impl AudioPeaksEnvelope {
    pub fn from_sidecar(data: AudioPeaksSidecar) -> Self {
        Self { data, retry_at: 0 }
    }
}

/// Extracts normalized waveform peaks from `audio` in kino's `.peaks` format (version 2).
///
/// Opposite-phase channels cannot cancel peaks because each bin takes `max(|L|, |R|)`.
/// If the number of bins exceeds `max_peaks`, adjacent pairs are merged cleanly just like
/// `backend/audio-peaks.mjs`.
pub fn extract_waveform_peaks(
    audio: &StereoAudio,
    peaks_per_second: usize,
    max_peaks: usize,
) -> AudioPeaksSidecar {
    let total_frames = audio.len();
    if total_frames == 0 || audio.sample_rate == 0 {
        return AudioPeaksSidecar::unavailable("no-audio");
    }

    let pps = peaks_per_second.max(1);
    let cap = max_peaks.clamp(2, MAX_AUDIO_PEAKS);
    let mut frames_per_peak = ((audio.sample_rate as f64) / pps as f64).round().max(1.0) as usize;
    let mut peaks: Vec<f32> = Vec::with_capacity((total_frames / frames_per_peak) + 1);
    let mut frames_in_peak = 0usize;
    let mut current_peak = 0.0_f32;

    for (&l, &r) in audio.left.iter().zip(audio.right.iter()) {
        if l.is_finite() {
            current_peak = current_peak.max(l.abs());
        }
        if r.is_finite() {
            current_peak = current_peak.max(r.abs());
        }
        frames_in_peak += 1;
        if frames_in_peak == frames_per_peak {
            peaks.push(current_peak);
            frames_in_peak = 0;
            current_peak = 0.0;
            if peaks.len() >= cap {
                peaks = downsample_peaks_by_2(&peaks);
                frames_per_peak *= 2;
            }
        }
    }
    if frames_in_peak > 0 {
        peaks.push(current_peak);
    }

    let largest = peaks.iter().copied().fold(0.0_f32, f32::max);
    if largest > 0.0 {
        for p in &mut peaks {
            *p = (*p / largest).clamp(0.0, 1.0);
        }
    }

    AudioPeaksSidecar {
        version: AUDIO_PEAK_VERSION,
        available: true,
        reason: None,
        duration: total_frames as f64 / audio.sample_rate as f64,
        seconds_per_peak: frames_per_peak as f64 / audio.sample_rate as f64,
        peaks,
    }
}

/// Convenience helper using kino's default `100` peaks/s and `120_000` peak cap.
pub fn extract_waveform_peaks_default(audio: &StereoAudio) -> AudioPeaksSidecar {
    extract_waveform_peaks(audio, AUDIO_PEAKS_PER_SECOND, MAX_AUDIO_PEAKS)
}

fn downsample_peaks_by_2(peaks: &[f32]) -> Vec<f32> {
    let mut out = Vec::with_capacity(peaks.len().div_ceil(2));
    for pair in peaks.chunks(2) {
        let v = if pair.len() == 2 {
            pair[0].max(pair[1])
        } else {
            pair[0]
        };
        out.push(v);
    }
    out
}

/// Onset / spectral-flux hit curves (`0.0..=1.0`) per frequency band (`engine/audioLevels.js`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BandHits {
    pub all: Vec<f64>,
    pub low: Vec<f64>,
    pub mid: Vec<f64>,
    pub high: Vec<f64>,
}

/// Multi-band energy envelopes (`.bands` sidecar format, version 3) for `behavior: "audio"`
/// and beat/onset reactive animation.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioBands {
    pub version: u32,
    pub rate: usize,
    pub duration: f64,
    pub all: Vec<f64>,
    pub low: Vec<f64>,
    pub mid: Vec<f64>,
    pub high: Vec<f64>,
    pub hits: BandHits,
}

/// Computes FFT bin boundaries `(low_end, mid_end)` for `150 Hz` and `2500 Hz` (`engine/audioLevels.js`).
pub fn band_edges(sample_rate: u32) -> (usize, usize) {
    let sr = sample_rate.max(1) as f64;
    let low_end = ((150.0 * BAND_FFT_FRAME as f64) / sr).ceil().max(2.0) as usize;
    let mid_end = ((2500.0 * BAND_FFT_FRAME as f64) / sr).ceil() as usize;
    (low_end, mid_end)
}

/// Computes `0.0..=1.0` onset hit strength from a band's level curve (`hitsOf` in `engine/audioLevels.js`).
pub fn hits_of(levels: &[f64]) -> Vec<f64> {
    if levels.is_empty() {
        return Vec::new();
    }
    let mut rises = Vec::with_capacity(levels.len());
    rises.push(0.0);
    for i in 1..levels.len() {
        rises.push((levels[i] - levels[i - 1]).max(0.0));
    }

    let mut positive: Vec<f64> = rises.iter().copied().filter(|&r| r > 0.0).collect();
    positive.sort_by(|a, b| b.total_cmp(a));
    let take_count = ((rises.len() as f64 * BAND_STRONG_SHARE).ceil() as usize).max(1);
    let top = &positive[..positive.len().min(take_count)];
    let strong = if top.is_empty() {
        0.0
    } else {
        top.iter().sum::<f64>() / top.len() as f64
    };

    rises
        .into_iter()
        .map(|rise| {
            let hit = if strong > 0.0 {
                (rise / strong).min(1.0)
            } else {
                0.0
            };
            if hit >= BAND_HIT_FLOOR {
                round3(hit)
            } else {
                0.0
            }
        })
        .collect()
}

/// Extracts four-band energy envelopes (`all`, `low < 150 Hz`, `mid 150..2500 Hz`, `high >= 2500 Hz`)
/// and onset `hits` at `rate` frames/second (default `30`), matching `engine/audioLevels.js` 1:1.
pub fn extract_audio_bands(audio: &StereoAudio, rate: usize) -> AudioBands {
    let mono = audio.to_mono();
    extract_audio_bands_mono(&mono, audio.sample_rate, rate)
}

/// Extracts multi-band energy envelopes from mono `f32` samples at `sample_rate` Hz.
pub fn extract_audio_bands_mono(samples: &[f32], sample_rate: u32, rate: usize) -> AudioBands {
    let rate = rate.max(1);
    let sr = sample_rate.max(1) as f64;
    let duration = samples.len() as f64 / sr;

    if samples.is_empty() {
        return AudioBands {
            version: AUDIO_LEVELS_VERSION,
            rate,
            duration: 0.0,
            all: Vec::new(),
            low: Vec::new(),
            mid: Vec::new(),
            high: Vec::new(),
            hits: BandHits {
                all: Vec::new(),
                low: Vec::new(),
                mid: Vec::new(),
                high: Vec::new(),
            },
        };
    }

    let hop = sr / rate as f64;
    let count = (samples.len() as f64 / hop).ceil().max(0.0) as usize;
    let window: Vec<f64> = (0..BAND_FFT_FRAME)
        .map(|i| 0.5 - 0.5 * (2.0 * PI * i as f64 / BAND_FFT_FRAME as f64).cos())
        .collect();
    let (low_edge, mid_edge) = band_edges(sample_rate);

    let mut re = vec![0.0_f64; BAND_FFT_FRAME];
    let mut im = vec![0.0_f64; BAND_FFT_FRAME];

    let mut db_all = Vec::with_capacity(count);
    let mut db_low = Vec::with_capacity(count);
    let mut db_mid = Vec::with_capacity(count);
    let mut db_high = Vec::with_capacity(count);

    let half_frame = (BAND_FFT_FRAME / 2) as isize;
    for frame in 0..count {
        let start = (frame as f64 * hop).round() as isize - half_frame;
        for i in 0..BAND_FFT_FRAME {
            let idx = start + i as isize;
            let sample = if idx >= 0 && (idx as usize) < samples.len() {
                let s = samples[idx as usize] as f64;
                if s.is_finite() { s } else { 0.0 }
            } else {
                0.0
            };
            re[i] = sample * window[i];
            im[i] = 0.0;
        }

        fft(&mut re, &mut im);

        let mut energy = [0.0_f64; 3];
        for bin in 1..(BAND_FFT_FRAME / 2) {
            let mag_sq = re[bin] * re[bin] + im[bin] * im[bin];
            if bin < low_edge {
                energy[0] += mag_sq;
            } else if bin < mid_edge {
                energy[1] += mag_sq;
            } else {
                energy[2] += mag_sq;
            }
        }

        let to_db = |e: f64| 10.0 * (e + 1e-12).log10();
        db_low.push(to_db(energy[0]));
        db_mid.push(to_db(energy[1]));
        db_high.push(to_db(energy[2]));
        db_all.push(to_db(energy[0] + energy[1] + energy[2]));
    }

    let normalize_band = |values: &[f64]| -> Vec<f64> {
        let top = values.iter().copied().fold(-100.0_f64, f64::max);
        values
            .iter()
            .map(|&v| {
                if top <= -100.0 {
                    0.0
                } else {
                    round3(((v - (top - BAND_RANGE_DB)) / BAND_RANGE_DB).clamp(0.0, 1.0))
                }
            })
            .collect()
    };

    let all = normalize_band(&db_all);
    let low = normalize_band(&db_low);
    let mid = normalize_band(&db_mid);
    let high = normalize_band(&db_high);

    let hits = BandHits {
        all: hits_of(&all),
        low: hits_of(&low),
        mid: hits_of(&mid),
        high: hits_of(&high),
    };

    AudioBands {
        version: AUDIO_LEVELS_VERSION,
        rate,
        duration,
        all,
        low,
        mid,
        high,
        hits,
    }
}
